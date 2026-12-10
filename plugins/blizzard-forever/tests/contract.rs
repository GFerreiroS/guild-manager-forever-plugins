//! Tests de contrato del plugin oficial `raidmgr/blizzard-forever` contra el host real.
//!
//! Sin red: comprueban el login hasta la redirección a Battle.net, los errores, el panel y
//! que sin secretos la sincronización no falla (no debe desactivar el plugin).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use raidmgr_plugin_host::{ButtonState, Component, Slot};
use raidmgr_plugin_testkit::TestHost;

const ID: &str = "raidmgr/blizzard-forever";

/// Raíz del repositorio de plugins.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn wasm() -> PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let target_dir = root().join("target/contract");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = Command::new(cargo)
            .current_dir(root())
            .args([
                "build",
                "--release",
                "--target",
                "wasm32-wasip2",
                "-p",
                "plugin-blizzard-forever",
                "--target-dir",
            ])
            .arg(&target_dir)
            .status()
            .expect("lanzar cargo");
        assert!(status.success(), "no compila plugin-blizzard-forever");
        // El manifiesto espera blizzard_forever.wasm: se copia con ese nombre.
        let built = target_dir.join("wasm32-wasip2/release/plugin_blizzard_forever.wasm");
        let out = target_dir.join("blizzard_forever.wasm");
        std::fs::copy(&built, &out).expect("copiar el wasm");
        out
    })
    .clone()
}

async fn plugin() -> TestHost {
    TestHost::new(here().join("plugin.toml"), wasm())
        .await
        .unwrap()
}

fn location(r: &raidmgr_plugin_host::HookResponse) -> String {
    r.headers
        .iter()
        .find(|(k, _)| k == "location")
        .map_or_else(String::new, |(_, v)| v.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn offers_login_and_redirects_to_battle_net() {
    let t = plugin().await;
    // Sin secretos el botón no sale (D-104); si alguien llama a mano, vuelve a la entrada.
    assert_eq!(t.host.identity_providers(), Vec::<(String, String)>::new());
    let r = t
        .host
        .hook(ID, "GET", "/login?state=abc", vec![], vec![])
        .await
        .unwrap();
    assert_eq!((r.status, location(&r).as_str()), (303, "/login"));
    assert!(
        t.logs()
            .await
            .unwrap()
            .iter()
            .any(|l| l.contains("faltan los secretos"))
    );

    t.set_secret("client_id", "mi-cliente").await.unwrap();
    t.set_secret("client_secret", "shh").await.unwrap();
    assert_eq!(
        t.host.identity_providers(),
        vec![(ID.to_owned(), "Battle.net".to_owned())]
    );
    let r = t
        .host
        .hook(ID, "GET", "/login?state=abc", vec![], vec![])
        .await
        .unwrap();
    assert_eq!(r.status, 303);
    assert_eq!(
        location(&r),
        "https://oauth.battle.net/authorize?response_type=code&client_id=mi-cliente&scope=openid%20wow.profile&state=abc\
         &redirect_uri=http%3A%2F%2Flocalhost%3A8080%2Fplugins%2Fraidmgr%2Fblizzard-forever%2Fhook%2Fcallback"
    );
    // El usuario cancela en Battle.net: de vuelta a la entrada, sin llamar a nadie.
    let r = t
        .host
        .hook(
            ID,
            "GET",
            "/callback?error=access_denied&state=abc",
            vec![],
            vec![],
        )
        .await
        .unwrap();
    assert_eq!((r.status, location(&r).as_str()), (303, "/login"));
    let r = t
        .host
        .hook(ID, "GET", "/otra", vec![], vec![])
        .await
        .unwrap();
    assert_eq!(r.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_without_secrets_is_not_a_failure_and_the_panel_says_why() {
    let t = plugin().await;
    // Sin configurar, la pestaña Guild (todo el mundo) no enseña nada; el detalle es del GM (D-96).
    assert!(t.render(Slot::GuildActions, 1, "es").await.is_none());
    let p = format!("{:?}", t.render(Slot::PluginAdmin, 0, "es").await.unwrap());
    assert!(
        p.contains("Faltan los secretos") && p.contains("Aún no se ha sincronizado"),
        "{p}"
    );
    t.job("sync-roster").await.unwrap();
    let p = format!("{:?}", t.render(Slot::PluginAdmin, 0, "en").await.unwrap());
    assert!(
        p.contains("missing secrets") && p.contains("Sync now"),
        "{p}"
    );
    // "Sincronizar ahora" deja la petición; la tarea de cada minuto la atiende. Mientras, gira.
    t.action("sync", None, None).await.unwrap();
    assert_eq!(
        sync_state(&t, Slot::PluginAdmin, 0).await,
        Some(ButtonState::Busy)
    );
    // Pulsar otra vez mientras está pedida no falla ni pide otra.
    t.action("sync", None, None).await.unwrap();
    t.job("sync-requested").await.unwrap();
    // Sin secretos no se llamó a Battle.net: no hay espera de 5 min.
    assert_eq!(
        sync_state(&t, Slot::PluginAdmin, 0).await,
        Some(ButtonState::Ready)
    );
    // En otros huecos no pinta nada.
    let c = t.character("Ana", "Luz").await.unwrap();
    assert!(t.render(Slot::CharacterPage, c, "es").await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_guild_tab_only_shows_the_sync_button() {
    let t = plugin().await;
    t.set_secret("client_id", "id").await.unwrap();
    t.set_secret("client_secret", "secreto").await.unwrap();
    let guild = t.render(Slot::GuildActions, 1, "es").await.unwrap();
    assert_eq!(guild.components.len(), 1, "{guild:?}");
    assert_eq!(
        sync_state(&t, Slot::GuildActions, 1).await,
        Some(ButtonState::Ready)
    );
    // El GM ve el detalle en la página del plugin.
    let admin = format!("{:?}", t.render(Slot::PluginAdmin, 0, "es").await.unwrap());
    assert!(admin.contains("Aún no se ha sincronizado"), "{admin}");
}

/// Estado del botón "Sincronizar ahora" en ese hueco.
async fn sync_state(t: &TestHost, slot: Slot, entity: i64) -> Option<ButtonState> {
    t.render(slot, entity, "es")
        .await?
        .components
        .into_iter()
        .find_map(|c| match c {
            Component::Button { state, .. } => Some(state),
            _ => None,
        })
}
