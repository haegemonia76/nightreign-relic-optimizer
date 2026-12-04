//! `GET /api/targets`: the Nightlord targets a Damage build can be tuned to
//! (issue #41, ADR 0012). Read-only view of `core/data/targets.toml`.

use nr_core::target::{DamageType, Status, TargetSet};
use serde_json::{Value, json};

/// The list of targets with their modifiers, statuses and the scaling rules.
///
/// Per target: `id`, `name`, `subtitle`, `group` (entries of one boss share
/// it), `phase` (or null), `weakness` (chip texts), `damage` (percent per
/// damage type, `0` neutral) and `status` (per status the chart `resistance`,
/// `0` immune, and its `level`: `immune`, `high`, `medium` or `low`).
pub fn targets_json() -> Value {
    let set = TargetSet::builtin();
    let targets: Vec<Value> = set
        .targets
        .iter()
        .map(|t| {
            let damage: serde_json::Map<String, Value> = DamageType::ALL
                .iter()
                .map(|d| (d.key().to_owned(), json!(t.modifier(*d))))
                .collect();
            let status: serde_json::Map<String, Value> = Status::ALL
                .iter()
                .map(|s| {
                    let resistance = t.status.get(s).copied().unwrap_or(0);
                    (
                        s.key().to_owned(),
                        json!({"resistance": resistance, "level": set.level(resistance).key()}),
                    )
                })
                .collect();
            json!({
                "id": t.id,
                "name": t.name,
                "subtitle": t.subtitle,
                "group": t.group_key(),
                "phase": t.phase,
                "weakness": t.weakness,
                "damage": damage,
                "status": status,
            })
        })
        .collect();
    json!({
        "source": set.source,
        "damage_types": DamageType::ALL.map(DamageType::key),
        "statuses": Status::ALL.map(Status::key),
        "targets": targets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_every_target_with_all_types_and_statuses() {
        let v = targets_json();
        let list = v["targets"].as_array().unwrap();
        assert_eq!(list.len(), 9);
        let tri = list.iter().find(|t| t["id"] == "tricephalos").unwrap();
        assert_eq!(tri["name"], "Tricephalos");
        assert_eq!(tri["weakness"][0], "Holy");
        assert_eq!(tri["damage"]["holy"], 35.0);
        assert_eq!(tri["damage"]["fire"], -50.0);
        assert_eq!(tri["damage"]["slash"], 0.0);
        assert_eq!(tri["damage"].as_object().unwrap().len(), 8);
        assert_eq!(tri["status"]["madness"]["level"], "immune");
        assert_eq!(tri["status"]["poison"]["resistance"], 541);
        assert_eq!(tri["status"]["poison"]["level"], "high");
        assert_eq!(tri["status"]["sleep"]["level"], "low");
        assert_eq!(tri["status"].as_object().unwrap().len(), 6);
        let phases: Vec<_> = list
            .iter()
            .filter(|t| t["group"] == "night-aspect")
            .collect();
        assert_eq!(phases.len(), 2);
    }
}
