//! Tests de contrato del plugin `raidmgr/resend` contra el host real. Sin red: nunca llega a
//! llamar a Resend (sin secretos o sin la concesión).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use raidmgr_plugin_host::{CallError, Email, Slot};
use raidmgr_plugin_testkit::{GrantMode, TestHost};

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn wasm() -> PathBuf {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = here().join("../..");
        let target_dir = root.join("target/contract");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = Command::new(cargo)
            .current_dir(&root)
            .args([
                "build",
                "--release",
                "--target",
                "wasm32-wasip2",
                "-p",
                "plugin-resend",
                "--target-dir",
            ])
            .arg(&target_dir)
            .status()
            .expect("lanzar cargo");
        assert!(status.success(), "no compila plugin-resend");
        let built = target_dir.join("wasm32-wasip2/release/plugin_resend.wasm");
        let out = target_dir.join("resend.wasm");
        std::fs::copy(&built, &out).expect("copiar el wasm");
        out
    })
    .clone()
}

fn email() -> Email {
    Email {
        to: "ana@example.com".into(),
        subject: "Hola".into(),
        text: "t".into(),
        html: "<p>t</p>".into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_only_with_the_grant_and_the_secrets() {
    let t = TestHost::new(here().join("plugin.toml"), wasm())
        .await
        .unwrap();
    assert_eq!(t.host.email_provider().as_deref(), Some("raidmgr/resend"));
    // Con write:email en "nada" (como al instalarlo), el core no lo usa.
    t.grant("write:email", GrantMode::Deny).await.unwrap();
    assert_eq!(
        t.host.send_email(&email()).await,
        Err(CallError::Unavailable)
    );

    t.grant("write:email", GrantMode::Direct).await.unwrap();
    // Sin secretos falla sin llamar a nadie, y el panel del GM lo dice.
    assert!(matches!(
        t.host.send_email(&email()).await,
        Err(CallError::Failed(_))
    ));
    let p = format!("{:?}", t.render(Slot::PluginAdmin, 0, "es").await.unwrap());
    assert!(
        p.contains("Faltan los secretos") && p.contains("faltan los secretos"),
        "{p}"
    );
    // Solo pinta en su página de administración.
    assert!(t.render(Slot::GuildActions, 1, "es").await.is_none());
}
