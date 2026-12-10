//! Imágenes de los personajes: lectura de `character-media` y elección del lote. Sin llamadas al
//! host.
//!
//! Respuesta de `/profile/wow/character/{nombre}-{apellido}/character-media?namespace=profile-forever-{región}`
//! (la misma forma que en Retail):
//!
//! ```json
//! { "assets": [ { "key": "avatar", "value": "https://render.worldofwarcraft.com/…-avatar.jpg" },
//!               { "key": "inset",  "value": "https://render.worldofwarcraft.com/…-inset.jpg" },
//!               { "key": "main-raw", "value": "…" } ] }
//! ```

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    key: String,
    value: String,
}

/// URLs de las dos imágenes que guarda el core.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Media {
    pub avatar: Option<String>,
    pub inset: Option<String>,
}

/// Solo se aceptan imágenes https del servidor de renders de Blizzard.
fn render_url(u: &str) -> bool {
    u.strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| host == "render.worldofwarcraft.com")
}

pub fn parse(json: &str) -> Result<Media, String> {
    let r: Response = serde_json_from_str(json)?;
    let mut m = Media::default();
    for a in r.assets {
        if !render_url(&a.value) {
            continue;
        }
        match a.key.as_str() {
            "avatar" => m.avatar = Some(a.value),
            "inset" => m.inset = Some(a.value),
            _ => {}
        }
    }
    Ok(m)
}

fn serde_json_from_str<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, String> {
    raidmgr_plugin_sdk::json::parse(s).map_err(|e| format!("{e:?}"))
}

/// Ruta del perfil: nombre y apellido en minúsculas unidos por guion.
pub fn slug(name: &str, surname: &str) -> String {
    format!("{}-{}", name.to_lowercase(), surname.to_lowercase())
}

/// Personajes que toca mirar ahora: los que nunca se miraron primero y luego los más antiguos,
/// solo si su última vez fue hace `refresh_ms` o más; como mucho `n`.
pub fn due(
    ids: &[i64],
    checked: &BTreeMap<i64, i64>,
    now_ms: i64,
    refresh_ms: i64,
    n: usize,
) -> Vec<i64> {
    let mut out: Vec<(Option<i64>, i64)> = ids
        .iter()
        .map(|id| (checked.get(id).copied(), *id))
        .filter(|(at, _)| at.is_none_or(|at| now_ms - at >= refresh_ms))
        .collect();
    out.sort_unstable();
    out.dedup();
    out.into_iter().take(n).map(|(_, id)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_avatar_and_inset_only_from_blizzard() {
        let m = parse(
            r#"{"assets":[
                {"key":"avatar","value":"https://render.worldofwarcraft.com/eu/a-avatar.jpg"},
                {"key":"inset","value":"https://evil.example/x.jpg"},
                {"key":"main-raw","value":"https://render.worldofwarcraft.com/eu/a.png"}]}"#,
        )
        .unwrap_or_default();
        assert_eq!(
            m.avatar.as_deref(),
            Some("https://render.worldofwarcraft.com/eu/a-avatar.jpg")
        );
        assert_eq!(m.inset, None);
        assert_eq!(parse("{}").unwrap_or_default(), Media::default());
        assert!(parse("nope").is_err());
    }

    #[test]
    fn slug_is_lowercase_with_hyphen() {
        assert_eq!(slug("Osric", "Mograine"), "osric-mograine");
    }

    #[test]
    fn never_checked_go_first_then_the_oldest_due() {
        let ids = [5, 1, 3, 9];
        let day = 86_400_000;
        let now = 10 * day;
        let checked = BTreeMap::from([(1, now - 2 * day), (3, now - day), (9, now - 60_000)]);
        // 5 nunca se miró; 1 y 3 ya tocan (1 es más antiguo); 9 es reciente.
        assert_eq!(due(&ids, &checked, now, day, 10), vec![5, 1, 3]);
        assert_eq!(due(&ids, &checked, now, day, 2), vec![5, 1]);
        assert_eq!(due(&ids, &BTreeMap::new(), now, day, 3), vec![1, 3, 5]);
        let all = BTreeMap::from([(1, now), (3, now), (5, now), (9, now)]);
        assert_eq!(due(&ids, &all, now, day, 10), Vec::<i64>::new());
    }
}
