//! Roster de la guild: lectura de la respuesta de la API y plan de cambios. Sin llamadas al host.
//!
//! Respuesta de `/data/wow/guild/{slug}/roster?namespace=profile-forever-{región}` (comprobada
//! con la API real el 07-12-2026):
//!
//! ```json
//! { "members": [ { "character": { "name": "Osric", "surname": "Mograine", "id": 365294,
//!     "level": 50, "playable_class": { "id": 2 }, "slug": "osric-mograine", … }, "rank": 4 } ] }
//! ```

use std::collections::{BTreeMap, HashSet};

use serde::Deserialize;

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    members: Vec<RawMember>,
}

#[derive(Deserialize)]
struct RawMember {
    character: RawCharacter,
    rank: u8,
}

#[derive(Deserialize)]
struct RawCharacter {
    name: String,
    #[serde(default)]
    surname: Option<String>,
    id: i64,
    #[serde(default)]
    level: Option<u32>,
    #[serde(default)]
    playable_class: Option<IdRef>,
}

#[derive(Deserialize)]
struct IdRef {
    id: u32,
}

/// Un miembro del roster de la guild.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub surname: String,
    pub blizzard_id: i64,
    pub class_id: Option<u32>,
    pub level: Option<u32>,
    pub rank: u8,
}

/// Lo leído del roster: los miembros válidos y cuántos se descartaron (sin apellido).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Roster {
    pub members: Vec<Member>,
    pub skipped: u32,
}

pub fn parse(json: &str) -> Result<Roster, String> {
    let r: Response = serde_json_from_str(json)?;
    let mut out = Roster::default();
    for m in r.members {
        let surname = m
            .character
            .surname
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let Some(surname) = surname else {
            out.skipped += 1;
            continue;
        };
        out.members.push(Member {
            name: m.character.name.trim().to_owned(),
            surname,
            blizzard_id: m.character.id,
            class_id: m.character.playable_class.map(|c| c.id),
            level: m.character.level,
            rank: m.rank,
        });
    }
    Ok(out)
}

fn serde_json_from_str<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, String> {
    raidmgr_plugin_sdk::json::parse(s).map_err(|e| format!("{e:?}"))
}

/// Lo que el core ya sabe de un personaje (de `domain-read`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: i64,
    pub region: String,
    pub name: String,
    pub surname: String,
    pub blizzard_id: Option<i64>,
    pub class_id: Option<u32>,
    pub level: Option<u32>,
    pub rank: Option<u8>,
    pub in_guild: bool,
}

/// Plan de una sincronización.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Altas o cambios.
    pub upserts: Vec<Member>,
    pub unchanged: u32,
    /// Personajes que ya no están en el roster (ids del core).
    pub left: Vec<i64>,
}

fn same(k: &Known, m: &Member) -> bool {
    k.in_guild
        && k.name == m.name
        && k.surname == m.surname
        && k.blizzard_id == Some(m.blizzard_id)
        && k.class_id == m.class_id
        && k.level == m.level
        && k.rank == Some(m.rank)
}

fn lookup(name: &str, surname: &str) -> String {
    format!("{}-{}", name.to_lowercase(), surname.to_lowercase())
}

/// Compara el roster con lo que hay en el core.
///
/// Solo se dan de baja personajes de la región que **ya vimos antes** en el roster (tienen
/// `blizzard_id`): uno dado de alta a mano y nunca visto no se toca. Si el roster viene vacío,
/// no se da de baja a nadie (sería más probable un fallo de la API que una guild vacía).
pub fn plan(region: &str, roster: &Roster, known: &[Known]) -> Plan {
    let by_bid: BTreeMap<i64, &Known> = known
        .iter()
        .filter_map(|k| k.blizzard_id.map(|b| (b, k)))
        .collect();
    let by_name: BTreeMap<String, &Known> = known
        .iter()
        .filter(|k| k.region == region)
        .map(|k| (lookup(&k.name, &k.surname), k))
        .collect();
    let mut p = Plan::default();
    for m in &roster.members {
        let k = by_bid
            .get(&m.blizzard_id)
            .or_else(|| by_name.get(&lookup(&m.name, &m.surname)));
        match k {
            Some(k) if same(k, m) => p.unchanged += 1,
            _ => p.upserts.push(m.clone()),
        }
    }
    if !roster.members.is_empty() {
        let seen: HashSet<i64> = roster.members.iter().map(|m| m.blizzard_id).collect();
        p.left = known
            .iter()
            .filter(|k| k.in_guild && k.region == region)
            .filter(|k| k.blizzard_id.is_some_and(|b| !seen.contains(&b)))
            .map(|k| k.id)
            .collect();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "_links": {}, "guild": {"name": "Test"},
      "members": [
        {"character": {"name": "Osric", "surname": "Mograine", "id": 10, "level": 50,
                       "playable_class": {"id": 2}, "slug": "osric-mograine"}, "rank": 4},
        {"character": {"name": "Ana", "surname": "Luz", "id": 11, "level": 60,
                       "playable_class": {"id": 5}}, "rank": 0},
        {"character": {"name": "SinApellido", "id": 12, "level": 3}, "rank": 7}
      ]
    }"#;

    fn known(id: i64, name: &str, surname: &str, bid: Option<i64>) -> Known {
        Known {
            id,
            region: "eu".into(),
            name: name.into(),
            surname: surname.into(),
            blizzard_id: bid,
            class_id: None,
            level: None,
            rank: None,
            in_guild: true,
        }
    }

    #[test]
    fn parses_members_and_skips_without_surname() {
        let r = parse(SAMPLE).unwrap_or_default();
        assert_eq!(r.skipped, 1);
        assert_eq!(
            r.members[0],
            Member {
                name: "Osric".into(),
                surname: "Mograine".into(),
                blizzard_id: 10,
                class_id: Some(2),
                level: Some(50),
                rank: 4,
            }
        );
        assert!(parse("no es json").is_err());
    }

    #[test]
    fn plans_new_changed_unchanged_and_left() {
        let r = parse(SAMPLE).unwrap_or_default();
        let ana = Known {
            class_id: Some(5),
            level: Some(60),
            rank: Some(0),
            ..known(2, "Ana", "Luz", Some(11))
        };
        let known = vec![
            // Alta manual sin blizzard_id: se reconoce por nombre y se actualiza.
            known(1, "osric", "MOGRAINE", None),
            ana,
            // Visto antes y ya no está: baja.
            known(3, "Ido", "Ya", Some(99)),
            // Alta manual nunca vista: no se toca.
            known(4, "Manual", "Pj", None),
            // Otra región: no se toca.
            Known {
                region: "us".into(),
                ..known(5, "Otro", "Lado", Some(98))
            },
        ];
        let p = plan("eu", &r, &known);
        assert_eq!(p.upserts.len(), 1);
        assert_eq!(p.upserts[0].blizzard_id, 10);
        assert_eq!(p.unchanged, 1);
        assert_eq!(p.left, vec![3]);
    }

    #[test]
    fn empty_roster_marks_nobody_as_left() {
        let p = plan("eu", &Roster::default(), &[known(3, "Ido", "Ya", Some(99))]);
        assert_eq!(p.left, [] as [i64; 0]);
    }
}
