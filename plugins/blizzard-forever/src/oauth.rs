//! OAuth de Battle.net (`oauth.battle.net`, igual en todas las regiones salvo China).

use raidmgr_plugin_sdk::url;
use serde::Deserialize;

pub const AUTHORIZE: &str = "https://oauth.battle.net/authorize";
pub const TOKEN: &str = "https://oauth.battle.net/token";
pub const USERINFO: &str = "https://oauth.battle.net/userinfo";

/// URL a la que se manda al navegador para entrar con Battle.net. `state` es el del core.
/// `openid` para saber la cuenta (id y `BattleTag`) y `wow.profile` para ver sus personajes y
/// reclamar solos los que están en la guild (D-72, D-104).
pub fn authorize_url(client_id: &str, redirect_uri: &str, state: &str) -> String {
    format!(
        "{AUTHORIZE}?{}",
        url::form(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("scope", "openid wow.profile"),
            ("state", state),
            ("redirect_uri", redirect_uri),
        ])
    )
}

pub fn code_body(code: &str, redirect_uri: &str) -> String {
    url::form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
    ])
}

pub fn client_credentials_body() -> String {
    url::form(&[("grant_type", "client_credentials")])
}

#[derive(Debug, Deserialize)]
pub struct Token {
    pub access_token: String,
    /// Segundos (normalmente 86 400).
    #[serde(default)]
    pub expires_in: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UserInfo {
    pub id: i64,
    #[serde(default)]
    pub battletag: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_is_encoded() {
        let u = authorize_url(
            "abc",
            "https://raid.example.com/plugins/raidmgr/blizzard-forever/hook/callback",
            "s1",
        );
        assert_eq!(
            u,
            "https://oauth.battle.net/authorize?response_type=code&client_id=abc&scope=openid%20wow.profile&state=s1\
             &redirect_uri=https%3A%2F%2Fraid.example.com%2Fplugins%2Fraidmgr%2Fblizzard-forever%2Fhook%2Fcallback"
        );
        assert_eq!(
            code_body("c+d", "https://x/cb"),
            "grant_type=authorization_code&code=c%2Bd&redirect_uri=https%3A%2F%2Fx%2Fcb"
        );
    }
}
