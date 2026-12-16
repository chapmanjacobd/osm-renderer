use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result};
use osmpbf::{Element, ElementReader, RelMemberType};
use quick_xml::events::Event;
use quick_xml::Reader as XmlReader;

pub type TagPairs = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberType {
    Node,
    Way,
    Relation,
}

#[derive(Debug, Clone)]
pub struct RelationMember {
    pub member_type: MemberType,
    pub id: i64,
    pub role: String,
}

pub trait OsmHandler {
    fn on_node(
        &mut self,
        id: i64,
        lon: f64,
        lat: f64,
        tags: TagPairs,
    ) -> Result<()>;
    fn on_way(
        &mut self,
        id: i64,
        refs: Vec<i64>,
        locations: Option<Vec<(f64, f64)>>,
        tags: TagPairs,
    ) -> Result<()>;
    fn on_relation(
        &mut self,
        id: i64,
        members: Vec<RelationMember>,
        tags: TagPairs,
    ) -> Result<()>;

    fn wants_way_geometry(&self, _id: i64, _tags: &TagPairs) -> bool {
        true
    }

    fn on_way_skipped(&mut self, _has_locations: bool) {}
}

pub trait RelationHandler {
    fn on_relation(
        &mut self,
        id: i64,
        members: Vec<(MemberType, i64)>,
        tags: TagPairs,
    ) -> Result<()>;
}

fn member_type(value: RelMemberType) -> MemberType {
    match value {
        RelMemberType::Node => MemberType::Node,
        RelMemberType::Way => MemberType::Way,
        RelMemberType::Relation => MemberType::Relation,
    }
}

pub fn read_elements(path: &Path, handler: &mut dyn OsmHandler) -> Result<()> {
    let is_pbf = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pbf"));
    if is_pbf {
        read_pbf(path, handler)
    } else {
        read_xml(path, handler)
    }
}

pub fn read_relations(path: &Path, handler: &mut dyn RelationHandler) -> Result<()> {
    let is_pbf = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pbf"));
    if !is_pbf {
        struct Adapter<'a> {
            inner: &'a mut dyn RelationHandler,
        }

        impl OsmHandler for Adapter<'_> {
            fn on_node(
                &mut self,
                _id: i64,
                _lon: f64,
                _lat: f64,
                _tags: TagPairs,
            ) -> Result<()> {
                Ok(())
            }

            fn on_way(
                &mut self,
                _id: i64,
                _refs: Vec<i64>,
                _locations: Option<Vec<(f64, f64)>>,
                _tags: TagPairs,
            ) -> Result<()> {
                Ok(())
            }

            fn on_relation(
                &mut self,
                id: i64,
                members: Vec<RelationMember>,
                tags: TagPairs,
            ) -> Result<()> {
                self.inner.on_relation(
                    id,
                    members
                        .into_iter()
                        .map(|member| (member.member_type, member.id))
                        .collect(),
                    tags,
                )
            }
        }

        return read_elements(path, &mut Adapter { inner: handler });
    }
    let reader = ElementReader::from_path(path)
        .with_context(|| format!("open {}", path.display()))?;
    let mut handler_error: Option<anyhow::Error> = None;
    reader
        .for_each(|element| {
            if handler_error.is_some() {
                return;
            }
            let Element::Relation(relation) = element else {
                return;
            };
            let members: Vec<(MemberType, i64)> = relation
                .members()
                .map(|member| (member_type(member.member_type), member.member_id))
                .collect();
            let tags: TagPairs = relation
                .tags()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            if let Err(error) = handler.on_relation(relation.id(), members, tags) {
                handler_error = Some(error);
            }
        })
        .with_context(|| format!("decode relations from {}", path.display()))?;
    if let Some(error) = handler_error {
        return Err(error);
    }
    Ok(())
}

fn read_pbf(path: &Path, handler: &mut dyn OsmHandler) -> Result<()> {
    let reader = ElementReader::from_path(path)
        .with_context(|| format!("open {}", path.display()))?;
    let mut handler_error: Option<anyhow::Error> = None;
    reader
        .for_each(|element| {
            if handler_error.is_some() {
                return;
            }
            let result = match element {
                Element::Node(node) => {
                    let tags: TagPairs = node
                        .tags()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    handler.on_node(node.id(), node.lon(), node.lat(), tags)
                }
                Element::DenseNode(node) => {
                    let tags: TagPairs = node
                        .tags()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    handler.on_node(node.id(), node.lon(), node.lat(), tags)
                }
                Element::Way(way) => {
                    let tags: TagPairs = way
                        .tags()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    if !handler.wants_way_geometry(way.id(), &tags) {
                        handler.on_way_skipped(way.node_locations().len() > 0);
                        Ok(())
                    } else {
                        let refs: Vec<i64> = way.refs().collect();
                        let location_iter = way.node_locations();
                        let locations = if location_iter.len() > 0 {
                            Some(
                                location_iter
                                    .map(|location| (location.lon(), location.lat()))
                                    .collect(),
                            )
                        } else {
                            None
                        };
                        handler.on_way(way.id(), refs, locations, tags)
                    }
                }
                Element::Relation(relation) => {
                    let members: Vec<RelationMember> = relation
                        .members()
                        .map(|member| {
                            let role = member.role().unwrap_or("").to_string();
                            RelationMember {
                                member_type: member_type(member.member_type),
                                id: member.member_id,
                                role,
                            }
                        })
                        .collect();
                    let tags: TagPairs = relation
                        .tags()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    handler.on_relation(relation.id(), members, tags)
                }
            };
            if let Err(error) = result {
                handler_error = Some(error);
            }
        })
        .with_context(|| format!("decode OSM PBF {}", path.display()))?;
    if let Some(error) = handler_error {
        return Err(error);
    }
    Ok(())
}

#[derive(Debug)]
enum Current {
    None,
    Node {
        id: i64,
        lon: f64,
        lat: f64,
        tags: TagPairs,
    },
    Way {
        id: i64,
        refs: Vec<i64>,
        tags: TagPairs,
    },
    Relation {
        id: i64,
        members: Vec<RelationMember>,
        tags: TagPairs,
    },
}

fn attr_map(event: &quick_xml::events::BytesStart<'_>, decoder: quick_xml::encoding::Decoder) -> Result<std::collections::HashMap<String, String>> {
    let mut map = std::collections::HashMap::new();
    for attribute in event.attributes() {
        let attribute = attribute.context("parse XML attribute")?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).to_string();
        let value = attribute
            .decode_and_unescape_value(decoder)
            .context("decode XML attribute")?
            .to_string();
        map.insert(key, value);
    }
    Ok(map)
}

fn xml_tag(event: &quick_xml::events::BytesStart<'_>, decoder: quick_xml::encoding::Decoder) -> Result<Option<(String, String)>> {
    let attributes = attr_map(event, decoder)?;
    if let (Some(key), Some(value)) = (attributes.get("k"), attributes.get("v")) {
        Ok(Some((key.clone(), value.clone())))
    } else {
        Ok(None)
    }
}

fn read_xml(path: &Path, handler: &mut dyn OsmHandler) -> Result<()> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = XmlReader::from_reader(BufReader::new(file));
    reader.config_mut().trim_text(true);
    let decoder = reader.decoder();
    let mut buffer = Vec::new();
    let mut current = Current::None;
    loop {
        buffer.clear();
        let event = reader
            .read_event_into(&mut buffer)
            .context("read OSM XML")?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(element) | Event::Empty(element) => {
                let name = String::from_utf8_lossy(element.name().as_ref()).to_string();
                match name.as_str() {
                    "node" => {
                        let attrs = attr_map(&element, decoder)?;
                        let id = attrs.get("id").context("node missing id")?.parse()?;
                        let lat = attrs.get("lat").context("node missing lat")?.parse()?;
                        let lon = attrs.get("lon").context("node missing lon")?.parse()?;
                        current = Current::Node {
                            id,
                            lon,
                            lat,
                            tags: Vec::new(),
                        };
                        if is_empty {
                            handler.on_node(id, lon, lat, Vec::new())?;
                            current = Current::None;
                        }
                    }
                    "way" => {
                        let attrs = attr_map(&element, decoder)?;
                        let id = attrs.get("id").context("way missing id")?.parse()?;
                        current = Current::Way {
                            id,
                            refs: Vec::new(),
                            tags: Vec::new(),
                        };
                        if is_empty {
                            handler.on_way(id, Vec::new(), None, Vec::new())?;
                            current = Current::None;
                        }
                    }
                    "relation" => {
                        let attrs = attr_map(&element, decoder)?;
                        let id = attrs.get("id").context("relation missing id")?.parse()?;
                        current = Current::Relation {
                            id,
                            members: Vec::new(),
                            tags: Vec::new(),
                        };
                        if is_empty {
                            handler.on_relation(id, Vec::new(), Vec::new())?;
                            current = Current::None;
                        }
                    }
                    "nd" => {
                        if let Current::Way { refs, .. } = &mut current {
                            let attrs = attr_map(&element, decoder)?;
                            if let Some(reference) = attrs.get("ref") {
                                refs.push(reference.parse()?);
                            }
                        }
                    }
                    "member" => {
                        if let Current::Relation { members, .. } = &mut current {
                            let attrs = attr_map(&element, decoder)?;
                            if let (Some(kind), Some(reference)) =
                                (attrs.get("type"), attrs.get("ref"))
                            {
                                let member_type = match kind.as_str() {
                                    "node" => MemberType::Node,
                                    "way" => MemberType::Way,
                                    "relation" => MemberType::Relation,
                                    _ => continue,
                                };
                                members.push(RelationMember {
                                    member_type,
                                    id: reference.parse()?,
                                    role: attrs.get("role").cloned().unwrap_or_default(),
                                });
                            }
                        }
                    }
                    "tag" => {
                        if let Some((key, value)) = xml_tag(&element, decoder)? {
                            match &mut current {
                                Current::Node { tags, .. }
                                | Current::Way { tags, .. }
                                | Current::Relation { tags, .. } => {
                                    tags.push((key, value));
                                }
                                Current::None => {}
                            }
                        }
                    }
                    "osm" | "bounds" => {}
                    _ => {}
                }
            }
            Event::End(element) => {
                let name = String::from_utf8_lossy(element.name().as_ref()).to_string();
                match (name.as_str(), &mut current) {
                    ("node", Current::Node { id, lon, lat, tags }) => {
                        let tags = std::mem::take(tags);
                        handler.on_node(*id, *lon, *lat, tags)?;
                        current = Current::None;
                    }
                    ("way", Current::Way { id, refs, tags }) => {
                        let refs = std::mem::take(refs);
                        let tags = std::mem::take(tags);
                        handler.on_way(*id, refs, None, tags)?;
                        current = Current::None;
                    }
                    ("relation", Current::Relation { id, members, tags }) => {
                        let members = std::mem::take(members);
                        let tags = std::mem::take(tags);
                        handler.on_relation(*id, members, tags)?;
                        current = Current::None;
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}
