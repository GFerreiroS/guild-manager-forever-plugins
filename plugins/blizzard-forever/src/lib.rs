//! Plugin oficial `raidmgr/blizzard-forever`.
//!
//! - **Entrar con Battle.net** (capacidad `identity`): `/hook/login` manda al navegador a
//!   Battle.net con el `state` del core; `/hook/callback` canjea el código, lee la cuenta
//!   (`id` y `BattleTag`) y se la confirma al core con `identity::complete_login`.
//! - **Sincronizar el roster de la guild** (capacidad `guild-sync`) cada hora o al pulsar
//!   "Sincronizar ahora": altas, cambios de clase, nivel y rango, y bajas.
//! - **Imágenes de los personajes** (capacidad `characters`): cada 5 minutos, un lote de pjs de la
//!   guild; el avatar y el retrato se descargan solo si su URL cambió.
//!
//! Secretos: `client_id` y `client_secret` de un cliente de develop.battle.net.

mod account;
mod oauth;
mod portraits;
mod roster;

use std::collections::BTreeMap;

use raidmgr_plugin_sdk::domain_write::GuildMemberSync;
use raidmgr_plugin_sdk::logging::Level;
use raidmgr_plugin_sdk::prelude::*;
use raidmgr_plugin_sdk::types::PortraitKind;
use raidmgr_plugin_sdk::{HOOK_BASE_HEADER, http_response, outbound_http, secrets};
use serde::{Deserialize, Serialize};

use crate::roster::Known;

struct BlizzardForever;

const KV_STATUS: &str = "status";
const KV_TOKEN: &str = "app-token";
const KV_REQUESTED: &str = "requested";
/// Hay una sincronización en marcha desde este instante (ms). La página se pinta con otra
/// instancia del plugin mientras tanto y así sabe que tiene que girar.
const KV_RUNNING: &str = "running";
/// Una marca de "en marcha" más vieja que esto es de una pasada que se cortó: no cuenta.
const RUNNING_STALE_MS: i64 = 2 * 60 * 1000;
const KV_PORTRAITS: &str = "portraits";
/// Cuándo se miró por última vez cada pj (id → ms).
const KV_PORTRAITS_CHECKED: &str = "portraits-checked";
/// Tope de pjs por pasada (cada minuto); el tiempo de la tarea suele cortar antes.
const PORTRAITS_PER_RUN: usize = 50;
/// Cada pj se vuelve a mirar una vez al día.
const PORTRAITS_REFRESH_MS: i64 = 24 * 60 * 60 * 1000;
/// Si falla, se reintenta en una hora (no en cada pasada).
const PORTRAITS_RETRY_MS: i64 = 60 * 60 * 1000;
/// Margen dentro de los 30 s que tiene una tarea.
const PORTRAITS_BUDGET_MS: i64 = 20_000;
/// Tras una sincronización (manual o automática) el botón espera 5 min: no saturar la API.
const SYNC_COOLDOWN_MS: i64 = 5 * 60 * 1000;

/// Por qué no se puede pulsar "Sincronizar ahora".
#[derive(Debug, PartialEq, Eq)]
enum SyncBlock {
    /// Ya hay una pedida y aún no ha terminado (vale para todos, no solo para quien la pidió).
    Pending,
    /// Se acaba de sincronizar: quedan estos milisegundos.
    Cooldown(i64),
}

/// ¿Se puede pedir una sincronización ahora? Una pasada sin secretos o sin slug no llamó a
/// Battle.net, así que no cuenta para la espera.
fn sync_block(
    requested: bool,
    running_since: Option<i64>,
    last: Option<&Status>,
    now: i64,
) -> Option<SyncBlock> {
    let running = running_since.is_some_and(|t| now - t < RUNNING_STALE_MS);
    if requested || running {
        return Some(SyncBlock::Pending);
    }
    let last =
        last.filter(|s| !matches!(s.error.as_deref(), Some("missing-secrets" | "missing-slug")))?;
    let left = last.at_ms + SYNC_COOLDOWN_MS - now;
    (left > 0).then_some(SyncBlock::Cooldown(left))
}

fn current_sync_block() -> Result<Option<SyncBlock>, PluginError> {
    let requested = kv::get(KV_REQUESTED)?.is_some();
    Ok(sync_block(
        requested,
        kv_json::<i64>(KV_RUNNING),
        kv_json::<Status>(KV_STATUS).as_ref(),
        now_ms(),
    ))
}

/// Resultado de la última sincronización (se enseña en el panel de la guild).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Status {
    at_ms: i64,
    members: u32,
    applied: u32,
    unchanged: u32,
    left: u32,
    denied: u32,
    skipped: u32,
    error: Option<String>,
}

/// Resultado de la última pasada de imágenes (panel de la guild).
#[derive(Debug, Default, Serialize, Deserialize)]
struct PortraitStatus {
    at_ms: i64,
    updated: u32,
    unchanged: u32,
    /// Pjs que la API no conoce (nivel < 10, sin logout, renombrados).
    missing: u32,
    denied: bool,
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct CachedToken {
    access_token: String,
    expires_at_ms: i64,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn kv_json<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    kv::get(key)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| json::parse(&s).ok())
}

fn kv_put<T: Serialize>(key: &str, v: &T) -> Result<(), PluginError> {
    kv::set(key, json::to_string(v)?.as_bytes())
}

struct Credentials {
    client_id: String,
    client_secret: String,
}

/// `None` si el GM aún no ha puesto los secretos.
fn credentials() -> Result<Option<Credentials>, PluginError> {
    let id = secrets::get("client_id")?.filter(|s| !s.trim().is_empty());
    let secret = secrets::get("client_secret")?.filter(|s| !s.trim().is_empty());
    Ok(id
        .zip(secret)
        .map(|(client_id, client_secret)| Credentials {
            client_id: client_id.trim().to_owned(),
            client_secret: client_secret.trim().to_owned(),
        }))
}

fn send(
    method: &str,
    url: &str,
    headers: Vec<(&str, String)>,
    body: Vec<u8>,
) -> Result<(u16, String), PluginError> {
    let (status, body) = send_raw(method, url, headers, body)?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn send_raw(
    method: &str,
    url: &str,
    headers: Vec<(&str, String)>,
    body: Vec<u8>,
) -> Result<(u16, Vec<u8>), PluginError> {
    let r = outbound_http::send(&HttpRequest {
        method: method.into(),
        url: url.into(),
        headers: headers
            .into_iter()
            .map(|(name, value)| HttpHeader {
                name: name.into(),
                value,
            })
            .collect(),
        body,
    })?;
    Ok((r.status, r.body))
}

fn ok_json<T: serde::de::DeserializeOwned>(
    what: &str,
    (status, body): (u16, String),
) -> Result<T, PluginError> {
    if status != 200 {
        return Err(PluginError::Internal(format!("{what}: HTTP {status}")));
    }
    json::parse(&body)
}

fn form_post(c: &Credentials, url: &str, body: String) -> Result<(u16, String), PluginError> {
    send(
        "POST",
        url,
        vec![
            (
                "authorization",
                raidmgr_plugin_sdk::basic_auth(&c.client_id, &c.client_secret),
            ),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ],
        body.into_bytes(),
    )
}

/// Token de aplicación (client credentials), guardado hasta un minuto antes de caducar.
fn app_token(c: &Credentials, fresh: bool) -> Result<String, PluginError> {
    let now = now_ms();
    if !fresh
        && let Some(t) = kv_json::<CachedToken>(KV_TOKEN)
        && t.expires_at_ms > now + 60_000
    {
        return Ok(t.access_token);
    }
    let t: oauth::Token = ok_json(
        "token",
        form_post(c, oauth::TOKEN, oauth::client_credentials_body())?,
    )?;
    let expires = now + t.expires_in.unwrap_or(3600) * 1000;
    kv_put(
        KV_TOKEN,
        &CachedToken {
            access_token: t.access_token.clone(),
            expires_at_ms: expires,
        },
    )?;
    Ok(t.access_token)
}

/// GET a la API con el token de aplicación.
fn api_get(c: &Credentials, url: &str) -> Result<(u16, String), PluginError> {
    let get = |token: &str| {
        send(
            "GET",
            url,
            vec![("authorization", format!("Bearer {token}"))],
            vec![],
        )
    };
    let r = get(&app_token(c, false)?)?;
    if r.0 == 401 {
        // Token revocado o caducado antes de tiempo: uno nuevo y otra vez.
        return get(&app_token(c, true)?);
    }
    Ok(r)
}

fn roster_json(c: &Credentials, region: &str, slug: &str) -> Result<String, PluginError> {
    let url = format!(
        "https://{region}.api.blizzard.com/data/wow/guild/{}/roster?namespace=profile-forever-{region}&locale=en_US",
        url::encode(slug)
    );
    let r = api_get(c, &url)?;
    match r.0 {
        200 => Ok(r.1),
        404 => Err(PluginError::Invalid(format!(
            "guild «{slug}» no encontrada en {region} (revisa el slug en Administración → Guild)"
        ))),
        s => Err(PluginError::Internal(format!("roster: HTTP {s}"))),
    }
}

/// Todos los personajes que conoce el core.
fn known_characters() -> Result<Vec<Known>, PluginError> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let page = domain_read::list_characters(after, 500)?;
        let Some(last) = page.last() else { break };
        after = Some(last.id);
        let n = page.len();
        out.extend(page.into_iter().map(|c| Known {
            id: c.id,
            region: c.region,
            name: c.name,
            surname: c.surname,
            blizzard_id: c.blizzard_id,
            class_id: c.class_id,
            level: c.level,
            rank: c.guild_rank_index,
            in_guild: c.in_guild,
        }));
        if n < 500 {
            break;
        }
    }
    Ok(out)
}

/// Sincroniza el roster. Sin secretos no hace nada (no cuenta como fallo del plugin).
fn sync() -> Result<Status, PluginError> {
    let mut st = Status {
        at_ms: now_ms(),
        ..Status::default()
    };
    let Some(c) = credentials()? else {
        st.error = Some("missing-secrets".into());
        return Ok(st);
    };
    let g = domain_read::get_guild()?;
    if g.slug.trim().is_empty() {
        st.error = Some("missing-slug".into());
        return Ok(st);
    }
    let r = roster::parse(&roster_json(&c, &g.region, &g.slug)?).map_err(PluginError::Invalid)?;
    st.members = u32::try_from(r.members.len()).unwrap_or(u32::MAX);
    st.skipped = r.skipped;
    let plan = roster::plan(&g.region, &r, &known_characters()?);
    st.unchanged = plan.unchanged;

    // write:guild-sync solo admite "directo" o "nada" (D-85): o se aplica o se deniega.
    for m in &plan.upserts {
        let o = domain_write::sync_guild_member(&GuildMemberSync {
            region: g.region.clone(),
            name: m.name.clone(),
            surname: m.surname.clone(),
            blizzard_id: Some(m.blizzard_id),
            class_id: m.class_id,
            level: m.level,
            rank_index: m.rank,
        })?;
        if matches!(o, WriteOutcome::Applied) {
            st.applied += 1;
        } else {
            st.denied += 1;
        }
    }
    for id in &plan.left {
        if matches!(domain_write::mark_left_guild(*id)?, WriteOutcome::Applied) {
            st.left += 1;
        } else {
            st.denied += 1;
        }
    }
    Ok(st)
}

/// Sincroniza dejando la marca de "en marcha" mientras dura (también la de cada hora).
fn run_sync() -> Result<(), PluginError> {
    kv_put(KV_RUNNING, &now_ms())?;
    kv::delete(KV_REQUESTED)?;
    let res = sync_and_record();
    kv::delete(KV_RUNNING)?;
    res
}

fn sync_and_record() -> Result<(), PluginError> {
    let st = match sync() {
        Ok(st) => st,
        Err(e) => {
            let st = Status {
                at_ms: now_ms(),
                error: Some(format!("{e:?}")),
                ..Status::default()
            };
            kv_put(KV_STATUS, &st)?;
            return Err(e);
        }
    };
    log(
        Level::Info,
        &format!(
            "roster: {} miembros, {} aplicados, {} sin cambios, {} bajas, {} denegados",
            st.members, st.applied, st.unchanged, st.left, st.denied
        ),
    );
    if let Some(e) = &st.error {
        log(Level::Warn, &format!("sincronización omitida: {e}"));
    }
    kv_put(KV_STATUS, &st)
}

// ---------------------------------------------------------------------------
// Imágenes
// ---------------------------------------------------------------------------

/// Clave del `kv` con la última URL guardada de una imagen.
fn portrait_key(id: i64, kind: PortraitKind) -> String {
    let k = match kind {
        PortraitKind::Avatar => "avatar",
        PortraitKind::Inset => "inset",
    };
    format!("portrait-{id}-{k}")
}

enum PortraitRun {
    Done,
    /// El GM no concedió write:characters: no sigue.
    Denied,
}

/// Trae y guarda las imágenes de un pj. Solo descarga las que cambiaron de URL.
fn portraits_of(
    c: &Credentials,
    region: &str,
    k: &Known,
    st: &mut PortraitStatus,
) -> Result<PortraitRun, PluginError> {
    let url = format!(
        "https://{region}.api.blizzard.com/profile/wow/character/{}/character-media?namespace=profile-forever-{region}&locale=en_US",
        url::encode(&portraits::slug(&k.name, &k.surname))
    );
    let (status, body) = api_get(c, &url)?;
    match status {
        200 => {}
        404 => {
            st.missing += 1;
            return Ok(PortraitRun::Done);
        }
        s => return Err(PluginError::Internal(format!("character-media: HTTP {s}"))),
    }
    let media = portraits::parse(&body).map_err(PluginError::Invalid)?;
    for (kind, url) in [
        (PortraitKind::Avatar, media.avatar),
        (PortraitKind::Inset, media.inset),
    ] {
        let Some(url) = url else { continue };
        let key = portrait_key(k.id, kind);
        if kv::get(&key)?.as_deref() == Some(url.as_bytes()) {
            st.unchanged += 1;
            continue;
        }
        // Sin cabecera de autorización: el servidor de renders es público.
        let (status, image) = send_raw("GET", &url, vec![], vec![])?;
        if status != 200 {
            log(
                Level::Warn,
                &format!("imagen de {} {}: HTTP {status}", k.name, k.surname),
            );
            continue;
        }
        match domain_write::set_character_portrait(k.id, kind, &image)? {
            WriteOutcome::Applied => {
                kv::set(&key, url.as_bytes())?;
                st.updated += 1;
            }
            WriteOutcome::Denied(_) => return Ok(PortraitRun::Denied),
        }
    }
    Ok(PortraitRun::Done)
}

/// Una pasada: el siguiente lote de pjs de la guild, dentro del tiempo de la tarea.
fn sync_portraits() -> Result<PortraitStatus, PluginError> {
    let started = now_ms();
    let mut st = PortraitStatus {
        at_ms: started,
        ..PortraitStatus::default()
    };
    let Some(c) = credentials()? else {
        st.error = Some("missing-secrets".into());
        return Ok(st);
    };
    let g = domain_read::get_guild()?;
    let known: Vec<Known> = known_characters()?
        .into_iter()
        .filter(|k| k.in_guild && k.region == g.region)
        .collect();
    let ids: Vec<i64> = known.iter().map(|k| k.id).collect();
    let mut checked: BTreeMap<i64, i64> = kv_json(KV_PORTRAITS_CHECKED).unwrap_or_default();
    // Fuera los que ya no están en la guild.
    checked.retain(|id, _| ids.contains(id));
    let batch = portraits::due(
        &ids,
        &checked,
        started,
        PORTRAITS_REFRESH_MS,
        PORTRAITS_PER_RUN,
    );
    for id in batch {
        if now_ms() - started > PORTRAITS_BUDGET_MS {
            break;
        }
        let Some(k) = known.iter().find(|k| k.id == id) else {
            continue;
        };
        match portraits_of(&c, &g.region, k, &mut st) {
            Ok(PortraitRun::Done) => {
                checked.insert(id, now_ms());
            }
            Ok(PortraitRun::Denied) => {
                st.denied = true;
                break;
            }
            Err(e) => {
                log(
                    Level::Warn,
                    &format!("imágenes de {} {}: {e:?}", k.name, k.surname),
                );
                st.error = Some(format!("{e:?}"));
                checked.insert(id, now_ms() - PORTRAITS_REFRESH_MS + PORTRAITS_RETRY_MS);
            }
        }
    }
    kv_put(KV_PORTRAITS_CHECKED, &checked)?;
    Ok(st)
}

fn run_portraits() -> Result<(), PluginError> {
    let st = sync_portraits()?;
    if st.updated > 0 || st.denied {
        log(
            Level::Info,
            &format!(
                "imágenes: {} nuevas, {} sin cambios, {} sin perfil{}",
                st.updated,
                st.unchanged,
                st.missing,
                if st.denied {
                    " (write:characters sin conceder)"
                } else {
                    ""
                }
            ),
        );
    }
    kv_put(KV_PORTRAITS, &st)
}

// ---------------------------------------------------------------------------
// Login
// ---------------------------------------------------------------------------

fn to_login(why: &str) -> HttpResponse {
    log(Level::Warn, &format!("login con Battle.net: {why}"));
    redirect("/login")
}

fn callback_uri(req: &HttpRequest) -> Option<String> {
    header(req, HOOK_BASE_HEADER).map(|b| format!("{b}/callback"))
}

fn login_start(req: &HttpRequest) -> Result<HttpResponse, String> {
    let state = query_param(req, "state").ok_or("falta state")?;
    let c = credentials()
        .map_err(|e| format!("{e:?}"))?
        .ok_or("faltan los secretos client_id y client_secret")?;
    let cb = callback_uri(req).ok_or("falta la URL del hook")?;
    Ok(redirect(&oauth::authorize_url(&c.client_id, &cb, &state)))
}

/// Pide el resumen de la cuenta con el token del usuario y le pasa al core sus personajes.
fn share_account_characters(account_id: &str, user_token: &str) -> Result<(), String> {
    let region = domain_read::get_guild()
        .map_err(|e| format!("{e:?}"))?
        .region;
    let (status, body) = send(
        "GET",
        &account::url(&region),
        vec![("authorization", format!("Bearer {user_token}"))],
        vec![],
    )
    .map_err(|e| format!("{e:?}"))?;
    let ids = match status {
        200 => account::character_ids(&body)?,
        // Sin personajes en Forever (o la cuenta aún no aparece): nada que reclamar.
        404 => Vec::new(),
        other => return Err(format!("HTTP {other}")),
    };
    let claimed =
        identity::set_account_characters(account_id, &ids).map_err(|e| format!("{e:?}"))?;
    if claimed > 0 {
        log(
            logging::Level::Info,
            &format!("{claimed} personajes reclamados al entrar con Battle.net"),
        );
    }
    Ok(())
}

fn login_callback(req: &HttpRequest) -> Result<HttpResponse, String> {
    if let Some(e) = query_param(req, "error") {
        return Err(format!("Battle.net respondió {e}"));
    }
    let code = query_param(req, "code").ok_or("falta code")?;
    let state = query_param(req, "state").ok_or("falta state")?;
    let c = credentials()
        .map_err(|e| format!("{e:?}"))?
        .ok_or("faltan los secretos")?;
    let cb = callback_uri(req).ok_or("falta la URL del hook")?;
    let token: oauth::Token = ok_json(
        "token",
        form_post(&c, oauth::TOKEN, oauth::code_body(&code, &cb)).map_err(|e| format!("{e:?}"))?,
    )
    .map_err(|e| format!("{e:?}"))?;
    let info: oauth::UserInfo = ok_json(
        "userinfo",
        send(
            "GET",
            oauth::USERINFO,
            vec![("authorization", format!("Bearer {}", token.access_token))],
            vec![],
        )
        .map_err(|e| format!("{e:?}"))?,
    )
    .map_err(|e| format!("{e:?}"))?;
    let account_id = info.id.to_string();
    // Reclamo automático (D-72): los pjs de la cuenta que están en la guild pasan a ser de
    // quien entra. Si falla, el login sigue (se pueden reclamar a mano).
    if let Err(why) = share_account_characters(&account_id, &token.access_token) {
        log(
            logging::Level::Warn,
            &format!("no se pudieron leer los personajes de la cuenta: {why}"),
        );
    }
    let path = identity::complete_login(
        &state,
        &identity::ExternalAccount {
            account_id,
            display_name: info.battletag,
        },
    )
    .map_err(|e| format!("el core rechazó el login: {e:?}"))?;
    Ok(redirect(&path))
}

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

/// `2026-12-07 11:31 UTC` (sin zona de la guild: el panel no la conoce).
fn fmt_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Días desde 1970-01-01 a fecha civil (algoritmo de H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        tod / 3600,
        (tod % 3600) / 60
    )
}

fn panel(locale: &str) -> Result<Panel, PluginError> {
    let es = locale == "es";
    let t = |a: &str, b: &str| if es { a.to_owned() } else { b.to_owned() };
    let mut components = Vec::new();
    if credentials()?.is_none() {
        components.push(Component::Badge(BadgeLevel::Warn.badge(&t(
            "Faltan los secretos client_id y client_secret",
            "Missing client_id and client_secret secrets",
        ))));
        components.push(Component::Text(t(
            "Crea un cliente en develop.battle.net con la Redirect URL <URL pública>/plugins/raidmgr/blizzard-forever/hook/callback y pon sus datos en Administración → Plugins → Battle.net.",
            "Create a client at develop.battle.net with Redirect URL <public URL>/plugins/raidmgr/blizzard-forever/hook/callback and enter its details in Admin → Plugins → Battle.net.",
        )));
    }
    match kv_json::<Status>(KV_STATUS) {
        None => components.push(Component::Text(t(
            "Aún no se ha sincronizado el roster.",
            "The roster has not been synced yet.",
        ))),
        Some(s) => {
            if let Some(e) = &s.error {
                let msg = match e.as_str() {
                    "missing-secrets" => t("faltan los secretos", "missing secrets"),
                    "missing-slug" => t("falta el slug de la guild", "the guild slug is missing"),
                    other => other.to_owned(),
                };
                components.push(Component::Badge(
                    BadgeLevel::Danger.badge(&format!("{}: {msg}", t("Error", "Error"))),
                ));
            }
            let kv = |k: String, v: String| KeyValue { key: k, value: v };
            components.push(Component::Pairs(vec![
                kv(t("Última sincronización", "Last sync"), fmt_utc(s.at_ms)),
                kv(
                    t("Miembros en Battle.net", "Members on Battle.net"),
                    s.members.to_string(),
                ),
                kv(
                    t("Altas y cambios", "New and changed"),
                    s.applied.to_string(),
                ),
                kv(t("Sin cambios", "Unchanged"), s.unchanged.to_string()),
                kv(t("Bajas", "Left"), s.left.to_string()),
                kv(t("Denegados", "Denied"), s.denied.to_string()),
                kv(
                    t("Sin apellido (omitidos)", "No surname (skipped)"),
                    s.skipped.to_string(),
                ),
            ]));
            if s.denied > 0 {
                components.push(Component::Text(t(
                    "Hay cambios sin aplicar: concede write:guild-sync en modo directo (Administración → Plugins → Battle.net).",
                    "Some changes were not applied: grant write:guild-sync in direct mode (Administration → Plugins → Battle.net).",
                )));
            }
        }
    }
    if let Some(ps) = kv_json::<PortraitStatus>(KV_PORTRAITS) {
        if ps.denied {
            components.push(Component::Badge(BadgeLevel::Warn.badge(&t(
                "Imágenes de los personajes desactivadas",
                "Character pictures are off",
            ))));
            components.push(Component::Text(t(
                "Para ver la cara de cada personaje, concede write:characters en modo directo (Administración → Plugins → Battle.net).",
                "To show each character's picture, grant write:characters in direct mode (Administration → Plugins → Battle.net).",
            )));
        } else {
            components.push(Component::Pairs(vec![KeyValue {
                key: t("Imágenes (última pasada)", "Pictures (last pass)"),
                value: format!(
                    "{} · {} {}",
                    fmt_utc(ps.at_ms),
                    ps.updated,
                    t("nuevas", "new")
                ),
            }]));
        }
    }
    components.push(sync_button(es)?);
    Ok(Panel {
        title: "Battle.net".into(),
        components,
    })
}

/// El botón "Sincronizar ahora". Si ya hay una pedida, gira; tras sincronizar, espera 5 min
/// (desactivado, con la cuenta atrás que pinta el core). Sin explicaciones (D-96, D-97).
fn sync_button(es: bool) -> Result<Component, PluginError> {
    let state = match current_sync_block()? {
        Some(SyncBlock::Pending) => ButtonState::Busy,
        Some(SyncBlock::Cooldown(left)) => {
            ButtonState::Wait(u32::try_from((left + 999) / 1000).unwrap_or(u32::MAX))
        }
        None => ButtonState::Ready,
    };
    Ok(Component::Button(ActionButton {
        label: if es { "Sincronizar ahora" } else { "Sync now" }.into(),
        action_id: "sync".into(),
        payload_json: None,
        confirm: None,
        state,
    }))
}

/// Botón de la cabecera de la pestaña Guild, que ve todo el mundo. Si el plugin aún no está
/// configurado no enseña nada; eso es cosa del GM y lo ve en la página del plugin.
fn guild_actions(locale: &str) -> Result<Option<Panel>, PluginError> {
    if credentials()?.is_none() || domain_read::get_guild()?.slug.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(Panel {
        title: "Battle.net".into(),
        components: vec![sync_button(locale == "es")?],
    }))
}

trait BadgeExt {
    fn badge(self, label: &str) -> raidmgr_plugin_sdk::ui::Badge;
}

impl BadgeExt for BadgeLevel {
    fn badge(self, label: &str) -> raidmgr_plugin_sdk::ui::Badge {
        raidmgr_plugin_sdk::ui::Badge {
            label: label.into(),
            level: self,
        }
    }
}

impl Guest for BlizzardForever {
    fn init(_config_json: String) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_event(_event: CoreEvent) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_schedule(job: String) -> Result<(), PluginError> {
        match job.as_str() {
            "sync-roster" => run_sync(),
            "sync-portraits" => run_portraits(),
            "sync-requested" => {
                if kv::get(KV_REQUESTED)?.is_none() {
                    return Ok(());
                }
                run_sync()
            }
            other => Err(PluginError::Invalid(format!("tarea desconocida: {other}"))),
        }
    }

    fn on_http(request: HttpRequest) -> HttpResponse {
        let res = match path(&request) {
            "/login" => login_start(&request),
            "/callback" => login_callback(&request),
            _ => return http_response(404, "text/plain", "no encontrado"),
        };
        res.unwrap_or_else(|why| to_login(&why))
    }

    fn render_panel(context: RenderContext) -> Result<Option<Panel>, PluginError> {
        match context.slot {
            Slot::GuildActions => guild_actions(&context.locale),
            // El detalle (cifras, errores, cómo configurarlo) solo en Administración → Plugins.
            Slot::PluginAdmin => panel(&context.locale).map(Some),
            _ => Ok(None),
        }
    }

    fn on_action(
        action_id: String,
        _payload_json: Option<String>,
        _viewer_user_id: Option<i64>,
    ) -> Result<(), PluginError> {
        match action_id.as_str() {
            // La sincronización tarda más de lo que permite una acción: se deja pedida.
            // Si ya hay una pedida o está en la espera de 5 min, no se hace nada (dos personas
            // pueden pulsar a la vez; no es un fallo del plugin).
            "sync" => match current_sync_block()? {
                Some(_) => Ok(()),
                None => kv::set(KV_REQUESTED, b"1"),
            },
            other => Err(PluginError::Invalid(other.to_owned())),
        }
    }

    fn call(_function: String, _args_json: String) -> Result<String, PluginError> {
        Err(PluginError::NotFound)
    }
}

raidmgr_plugin_sdk::export_plugin!(BlizzardForever with_types_in raidmgr_plugin_sdk::bindings);

#[cfg(test)]
mod tests {
    use super::{RUNNING_STALE_MS, SYNC_COOLDOWN_MS, Status, SyncBlock, fmt_utc, sync_block};

    fn at(ms: i64, error: Option<&str>) -> Status {
        Status {
            at_ms: ms,
            error: error.map(str::to_owned),
            ..Status::default()
        }
    }

    #[test]
    fn sync_button_waits_for_pending_and_cooldown() {
        let now = 10 * SYNC_COOLDOWN_MS;
        // Nunca sincronizado: se puede.
        assert_eq!(sync_block(false, None, None, now), None);
        // Ya pedida: nadie puede pedir otra.
        assert_eq!(sync_block(true, None, None, now), Some(SyncBlock::Pending));
        // En marcha (también la automática): gira.
        assert_eq!(
            sync_block(false, Some(now - 5_000), None, now),
            Some(SyncBlock::Pending)
        );
        // Una marca vieja es de una pasada que se cortó: no bloquea.
        assert_eq!(
            sync_block(false, Some(now - RUNNING_STALE_MS), None, now),
            None
        );
        // Hace 1 min: quedan 4.
        let one_min = 60_000;
        assert_eq!(
            sync_block(false, None, Some(&at(now - one_min, None)), now),
            Some(SyncBlock::Cooldown(SYNC_COOLDOWN_MS - one_min))
        );
        // Un fallo de Battle.net también cuenta (sí se llamó a la API).
        assert!(sync_block(false, None, Some(&at(now - one_min, Some("Http"))), now).is_some());
        // Pasados los 5 min: se puede.
        assert_eq!(
            sync_block(false, None, Some(&at(now - SYNC_COOLDOWN_MS, None)), now),
            None
        );
        // Sin secretos no se llamó a la API: no hay espera.
        assert_eq!(
            sync_block(false, None, Some(&at(now, Some("missing-secrets"))), now),
            None
        );
    }

    #[test]
    fn formats_utc_dates() {
        assert_eq!(fmt_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(fmt_utc(1_796_643_060_000), "2026-12-07 11:31 UTC");
        assert_eq!(fmt_utc(951_782_400_000), "2000-02-29 00:00 UTC");
    }
}
