//! What the entity inspector shows, apart from how: several selected entities merged into
//! one property list, a `choices` property's menu, and a colour property read.

use map_model::fgd::Choice;

/// The value shown when the selected entities do not agree on a property.
pub const MULTIPLE_VALUES: &str = "<multiple>";

/// Merges the selected entities into one for the property grid: a key every entity has,
/// with the shared value, or [`MULTIPLE_VALUES`] where they differ.
pub fn merge_entities<'a>(
    entities: impl Iterator<Item = &'a map_model::node::EntityNode> + Clone,
) -> map_model::node::EntityNode {
    let children = entities
        .clone()
        .next()
        .map(|e| e.children.clone())
        .unwrap_or_default();
    map_model::node::EntityNode {
        children,
        ..merge_properties(entities)
    }
}

/// The property grid needs only key/value pairs. Do not copy the geometry of the
/// first brush entity into the inspector's snapshot.
pub fn merge_properties<'a>(
    mut entities: impl Iterator<Item = &'a map_model::node::EntityNode> + Clone,
) -> map_model::node::EntityNode {
    let mut properties = Vec::new();
    if let Some(first) = entities.next() {
        properties.reserve(first.properties.len());
        'property: for (key, value) in &first.properties {
            let mut same = true;
            for entity in entities.clone() {
                let Some(other) = entity.property(key) else {
                    continue 'property;
                };
                same &= other == value;
            }
            properties.push((
                key.clone(),
                if same {
                    value.clone()
                } else {
                    MULTIPLE_VALUES.to_owned()
                },
            ));
        }
    }
    map_model::node::EntityNode {
        properties,
        children: Vec::new(),
    }
}

/// The dropdown contents for a `choices` property: a label and a value per entry, and
/// which one is selected.
pub struct ChoiceMenu {
    pub labels: Vec<String>,
    pub values: Vec<String>,
    pub selected: usize,
}

/// `SmartChoiceEditor`'s editable combo box: the class's choices, plus -- when the value
/// the map wrote is not one of them -- that value as a last entry, so it is shown and kept
/// rather than silently swapped for the first choice.
pub fn choice_menu(choices: &[Choice], value: &str) -> ChoiceMenu {
    let mut labels: Vec<String> = choices
        .iter()
        .map(|choice| format!("{} — {}", choice.value, choice.description))
        .collect();
    let mut values: Vec<String> = choices.iter().map(|c| c.value.clone()).collect();

    let selected = choices
        .iter()
        .position(|c| c.value == value)
        .unwrap_or_else(|| {
            labels.push(format!("{value} — (not a listed choice)"));
            values.push(value.to_string());
            values.len() - 1
        });

    ChoiceMenu {
        labels,
        values,
        selected,
    }
}

/// A colour written as three numbers, as the map format holds one.
///
/// Some games write them from 0 to 255 and some from 0 to 1; a value above 1 can only be
/// the first, which is what tells them apart.
pub fn parse_colour(value: &str) -> Option<[f32; 3]> {
    let rgb = read_components(value)?;
    Some(normalize_colour(rgb, rgb.iter().all(|v| *v <= 1.)))
}

/// Reads a declared colour without guessing its units from dark RGB values or brightness.
pub fn parse_declared_colour(value: &str, normalized: bool) -> Option<[f32; 3]> {
    Some(normalize_colour(read_components(value)?, normalized))
}

fn read_components(value: &str) -> Option<[f32; 3]> {
    let mut parts = value.split_whitespace();
    let mut rgb = [0.; 3];
    for c in &mut rgb {
        let v = parts.next()?.parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        *c = v;
    }
    Some(rgb)
}

fn normalize_colour(rgb: [f32; 3], normalized: bool) -> [f32; 3] {
    let scale = if normalized { 1. } else { 255. };
    rgb.map(|c| (c / scale).clamp(0., 1.))
}

/// Replaces RGB while retaining additional components, notably Half-Life brightness.
pub fn write_colour(value: &str, rgb: [u8; 3], normalized: bool) -> String {
    let mut parts: Vec<String> = rgb
        .into_iter()
        .map(|c| {
            if normalized {
                (f64::from(c) / 255.).to_string()
            } else {
                c.to_string()
            }
        })
        .collect();
    parts.extend(value.split_whitespace().skip(3).map(str::to_owned));
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_model::fgd::Choice;

    #[test]
    fn colour_brightness_does_not_change_rgb_units_and_bad_components_are_rejected() {
        assert_eq!(parse_colour("1 0.5 0 300"), Some([1., 0.5, 0.]));
        for text in ["NaN 1 1", "inf 1 1", "bad 1 1 1", "1 bad 1 1"] {
            assert!(parse_colour(text).is_none(), "{text}");
        }
    }

    #[test]
    fn a_choice_menu_keeps_a_value_the_class_does_not_list() {
        let choices = vec![
            Choice {
                value: "0".to_string(),
                description: "Off".to_string(),
            },
            Choice {
                value: "1".to_string(),
                description: "On".to_string(),
            },
        ];

        // A listed value selects its own entry, and adds nothing.
        let menu = choice_menu(&choices, "1");
        assert_eq!(menu.values, vec!["0", "1"]);
        assert_eq!(menu.selected, 1);

        // A value the map wrote that is not listed is appended and selected.
        let menu = choice_menu(&choices, "7");
        assert_eq!(menu.values, vec!["0", "1", "7"]);
        assert_eq!(menu.selected, 2);
        assert!(menu.labels[2].contains("not a listed choice"));
    }

    #[test]
    fn a_colour_in_bytes_is_read_as_bytes() {
        let colour = parse_colour("255 128 0").expect("three numbers");
        geometry_math::assert_approx_eq!(colour[0], 1.0, 1e-3);
        geometry_math::assert_approx_eq!(colour[1], 128.0 / 255.0, 1e-3);
        geometry_math::assert_approx_eq!(colour[2], 0.0, 1e-3);
    }

    #[test]
    fn a_colour_in_fractions_is_read_as_fractions() {
        // Nothing above one, so the numbers can only be fractions -- reading them as bytes
        // would make every such colour almost black.
        let colour = parse_colour("1 0.5 0").expect("three numbers");
        geometry_math::assert_approx_eq!(colour[0], 1.0, 1e-3);
        geometry_math::assert_approx_eq!(colour[1], 0.5, 1e-3);
        geometry_math::assert_approx_eq!(colour[2], 0.0, 1e-3);
    }

    #[test]
    fn a_colour_with_more_than_three_numbers_uses_the_first_three() {
        // Some games put a brightness after the colour.
        let colour = parse_colour("255 255 255 300").expect("three numbers");
        geometry_math::assert_approx_eq!(colour[0], 1.0, 1e-3);
    }

    #[test]
    fn anything_that_is_not_a_colour_is_not_one() {
        assert!(parse_colour("").is_none());
        assert!(parse_colour("255 128").is_none());
        assert!(parse_colour("red").is_none());
    }

    #[test]
    fn a_colour_out_of_range_is_brought_back_into_it() {
        let colour = parse_colour("300 -20 128").expect("three numbers");
        geometry_math::assert_approx_eq!(colour[0], 1.0, 1e-3);
        geometry_math::assert_approx_eq!(colour[1], 0.0, 1e-3);
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use map_model::node::{EntityNode, Node, NodeKind};

    #[test]
    fn lightweight_merge_copies_only_shared_properties() {
        let second = EntityNode {
            properties: vec![
                ("class".into(), "light".into()),
                ("light".into(), "20".into()),
            ],
            children: vec![],
        };
        let first = EntityNode {
            properties: vec![
                ("class".into(), "light".into()),
                ("light".into(), "10".into()),
                ("unique".into(), "1".into()),
            ],
            children: vec![Node::new(NodeKind::Entity(second.clone()))],
        };
        let entities = [&first, &second];
        let flat = merge_properties(entities.into_iter());
        assert!(flat.children.is_empty());
        assert_eq!(flat.property("class"), Some("light"));
        assert_eq!(flat.property("light"), Some(MULTIPLE_VALUES));
        assert_eq!(flat.property("unique"), None);
        let full = merge_entities(entities.into_iter());
        assert_eq!(flat.properties, full.properties);
        assert_eq!(full.children.len(), 1);
    }
}
