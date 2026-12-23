use std::collections::HashMap;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

const EMBEDDED_CATALOG: &str = include_str!("../layers.json");

#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    tag_fields: Vec<String>,
    layers: Vec<LayerJson>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayerSpec {
    pub name: String,
    pub label: String,
    pub category: String,
    #[allow(dead_code)]
    pub where_sql: String,
    pub expr: Expr,
}

impl LayerSpec {
    fn from_json(value: LayerJson) -> Self {
        Self {
            name: value.name,
            label: value.label,
            category: value.category,
            where_sql: value.where_sql,
            expr: value.expr,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct LayerJson {
    name: String,
    label: String,
    category: String,
    #[serde(rename = "where")]
    where_sql: String,
    expr: Expr,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Expr {
    Eq { column: String, value: String },
    In { column: String, values: Vec<String> },
    NotIn { column: String, values: Vec<String> },
    Present { column: String },
    Token { column: String, values: Vec<String> },
    GeReal { column: String, value: f64 },
    Any { args: Vec<Expr> },
    All { args: Vec<Expr> },
    Not { arg: Box<Expr> },
}

impl Expr {
    pub fn eval(&self, tags: &Tags) -> bool {
        match self {
            Expr::Eq { column, value } => tags.get(column) == Some(value.as_str()),
            Expr::In { column, values } => tags
                .get(column)
                .is_some_and(|v| values.iter().any(|candidate| candidate == v)),
            Expr::NotIn { column, values } => match tags.get(column) {
                Some(v) => values.iter().all(|candidate| candidate != v),
                None => false,
            },
            Expr::Present { column } => tags.get(column).is_some_and(|v| !v.is_empty()),
            Expr::Token { column, values } => {
                let raw = tags.get(column).unwrap_or("");
                let normalized = raw.replace(';', ",").replace(' ', "");
                let wrapped = format!(",{normalized},");
                values
                    .iter()
                    .any(|value| wrapped.contains(&format!(",{value},")))
            }
            Expr::GeReal { column, value } => tags
                .get(column)
                .and_then(|v| v.parse::<f64>().ok())
                .is_some_and(|parsed| parsed >= *value),
            Expr::Any { args } => args.iter().any(|arg| arg.eval(tags)),
            Expr::All { args } => args.iter().all(|arg| arg.eval(tags)),
            Expr::Not { arg } => !arg.eval(tags),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Tags {
    values: Vec<(String, String)>,
}

impl Tags {
    pub fn new(values: Vec<(String, String)>) -> Self {
        Self { values }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    }

    pub fn raw_get(&self, key: &str) -> Option<&str> {
        self.get(key)
    }
}

#[derive(Debug, Clone)]
pub struct Catalog {
    pub layers: Vec<LayerSpec>,
    key_by_column: HashMap<String, String>,
}

impl Catalog {
    pub fn load_embedded() -> Result<Self> {
        Self::from_json(EMBEDDED_CATALOG)
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let parsed: CatalogFile = serde_json::from_str(text).context("parse layer catalog")?;
        let layers = parsed
            .layers
            .into_iter()
            .map(LayerSpec::from_json)
            .collect();
        let mut key_by_column = HashMap::new();
        for field in parsed.tag_fields {
            key_by_column.insert(field.replace(':', "_"), field);
        }
        Ok(Self {
            layers,
            key_by_column,
        })
    }

    pub fn osm_key<'a>(&'a self, column: &'a str) -> &'a str {
        self.key_by_column
            .get(column)
            .map(String::as_str)
            .unwrap_or(column)
    }

    pub fn normalize_tags<'a, I>(&self, pairs: I) -> Tags
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut values = Vec::new();
        for (key, value) in pairs {
            let normalized = key.replace(':', "_");
            if self.key_by_column.contains_key(&normalized) {
                values.push((normalized, value.to_string()));
            }
        }
        Tags::new(values)
    }

    pub fn matching_layers(&self, tags: &Tags) -> Vec<usize> {
        self.layers
            .iter()
            .enumerate()
            .filter_map(|(index, layer)| layer.expr.eval(tags).then_some(index))
            .collect()
    }

    pub fn layer_index(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|layer| layer.name == name)
    }
}

pub fn select_layers(catalog: &Catalog, value: Option<&str>) -> Result<Vec<usize>> {
    match value {
        None => Ok((0..catalog.layers.len()).collect()),
        Some(value) => {
            let names: Vec<&str> = value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() {
                bail!("no layer names selected");
            }
            let mut selected = Vec::new();
            let mut unknown = Vec::new();
            for name in names {
                match catalog.layer_index(name) {
                    Some(index) => {
                        if !selected.contains(&index) {
                            selected.push(index);
                        }
                    }
                    None => unknown.push(name),
                }
            }
            if !unknown.is_empty() {
                bail!("unknown layer(s): {}", unknown.join(", "));
            }
            Ok(selected)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_has_all_layers() {
        let catalog = Catalog::load_embedded().unwrap();
        assert_eq!(catalog.layers.len(), 224);
        assert_eq!(catalog.layers[0].name, "osm_ambiguous_buildings");
    }

    #[test]
    fn token_matches_semicolon_tokens_and_ignores_spaces() {
        let expr: Expr = serde_json::from_str(
            r#"{"op":"token","column":"cuisine","values":["pizza","italian"]}"#,
        )
        .unwrap();
        let tags = Tags::new(vec![("cuisine".into(), "italian; pizza".into())]);
        assert!(expr.eval(&tags));
        let tags = Tags::new(vec![("cuisine".into(), "italianx".into())]);
        assert!(!expr.eval(&tags));
    }

    #[test]
    fn missing_not_in_matches_sql_coalesce_false() {
        let expr: Expr =
            serde_json::from_str(r#"{"op":"not_in","column":"parking","values":["no"]}"#).unwrap();
        assert!(!expr.eval(&Tags::default()));
        let tags = Tags::new(vec![("parking".into(), "yes".into())]);
        assert!(expr.eval(&tags));
    }

    #[test]
    fn height_maps_laundered_column_to_osm_key() {
        let catalog = Catalog::load_embedded().unwrap();
        let index = catalog.layer_index("osm_building_height_30m").unwrap();
        let tags = catalog.normalize_tags([("building:levels", "12")]);
        assert!(catalog.layers[index].expr.eval(&tags));
    }

    #[test]
    fn recovered_mapping_fixes_match_expected_tags() {
        let catalog = Catalog::load_embedded().unwrap();
        let matches = |layer: &str, tags: &[(&str, &str)]| {
            let index = catalog.layer_index(layer).unwrap();
            let normalized = catalog.normalize_tags(tags.iter().copied());
            catalog.layers[index].expr.eval(&normalized)
        };
        type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], bool);
        let cases: &[Case] = &[
            ("osm_nightclubs", &[("amenity", "nightclub")], true),
            ("osm_fashion_beauty", &[("shop", "clothes")], true),
            ("osm_fashion_beauty", &[("shop", "beauty")], true),
            ("osm_vegetarian", &[("diet:vegetarian", "yes")], true),
            ("osm_vegetarian", &[("diet:vegan", "only")], true),
            ("osm_community_orgs", &[("operator:type", "private_non_profit")], true),
            ("osm_cuisine_seafood", &[("shop", "seafood")], true),
            ("osm_schools", &[("amenity", "driving_school")], true),
            ("osm_hospitals", &[("healthcare:speciality", "cardiology")], true),
            ("osm_emergency", &[("emergency", "yes")], true),
            ("osm_emergency", &[("emergency", "no")], false),
            ("osm_covered", &[("covered", "partial")], true),
            ("osm_covered", &[("covered", "no")], false),
            ("osm_seasonal", &[("seasonal", "summer")], true),
            ("osm_seasonal", &[("seasonal", "no")], false),
            ("osm_power", &[("power_supply", "yes")], true),
            ("osm_construction", &[("construction", "residential")], true),
        ];
        for &(layer, tags, expected) in cases {
            assert_eq!(matches(layer, tags), expected, "{layer} with {tags:?}");
        }
    }
}
