//! Resumen de la cuenta de Battle.net (`/profile/user/wow?namespace=profile-forever-{región}`,
//! con el token del usuario y el scope `wow.profile`): los personajes de la cuenta, para que el
//! core reclame solos los que están en la guild (D-72).
//!
//! Forever no lo documenta: se asume la forma de siempre (`wow_accounts[].characters[].id`) y
//! cualquier otra cosa se trata como "sin personajes". El `id` es el mismo que el del roster.

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
struct Summary {
    #[serde(default)]
    wow_accounts: Vec<WowAccount>,
}

#[derive(Debug, Default, Deserialize)]
struct WowAccount {
    #[serde(default)]
    characters: Vec<CharacterRef>,
}

#[derive(Debug, Deserialize)]
struct CharacterRef {
    id: i64,
}

/// Identificadores de los personajes de todas las cuentas de World of Warcraft de la cuenta de Battle.net, sin repetir.
pub fn character_ids(json: &str) -> Result<Vec<i64>, String> {
    let s: Summary = raidmgr_plugin_sdk::json::parse(json).map_err(|e| format!("{e:?}"))?;
    let mut ids: Vec<i64> = s
        .wow_accounts
        .into_iter()
        .flat_map(|a| a.characters)
        .map(|c| c.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub fn url(region: &str) -> String {
    format!(
        "https://{region}.api.blizzard.com/profile/user/wow?namespace=profile-forever-{region}&locale=en_US"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_characters_of_every_wow_account() {
        let json = r#"{
            "_links": {"self": {"href": "x"}},
            "id": 1,
            "wow_accounts": [
                {"id": 11, "characters": [
                    {"character": {"href": "a"}, "name": "Ana", "id": 300, "level": 60},
                    {"name": "Bea", "id": 100}
                ]},
                {"id": 12, "characters": [{"name": "Ana", "id": 300}]},
                {"id": 13}
            ]
        }"#;
        assert_eq!(character_ids(json), Ok(vec![100, 300]));
        assert_eq!(character_ids("{}"), Ok(vec![]));
        assert!(character_ids("no es json").is_err());
        assert_eq!(
            url("eu"),
            "https://eu.api.blizzard.com/profile/user/wow?namespace=profile-forever-eu&locale=en_US"
        );
    }
}
