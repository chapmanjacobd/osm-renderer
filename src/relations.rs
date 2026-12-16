use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::catalog::Catalog;
use crate::osm::{MemberType, RelationHandler, TagPairs, read_relations};

const CACHE_MAGIC: &[u8; 8] = b"OSMREL1\0";

#[derive(Debug, Clone)]
pub struct RelationMemberRef {
    pub member_type: MemberType,
    pub id: i64,
}

#[derive(Debug, Clone)]
pub struct RelationRecord {
    pub members: Vec<RelationMemberRef>,
    pub layers: Vec<usize>,
    pub is_multipolygon: bool,
}

#[derive(Debug, Default)]
pub struct RelationMetadata {
    pub selected_layers: Vec<usize>,
    pub relations: Vec<RelationRecord>,
    pub needed_way_ids: HashSet<i64>,
    pub multipolygon_way_ids: HashSet<i64>,
    pub needed_node_ids: HashSet<i64>,
}

struct RelationCollector<'a> {
    catalog: &'a Catalog,
    selected: &'a [bool],
    relations: Vec<RelationRecord>,
}

impl RelationHandler for RelationCollector<'_> {
    fn on_relation(
        &mut self,
        _id: i64,
        members: Vec<(MemberType, i64)>,
        tags: TagPairs,
    ) -> Result<()> {
        if tags.is_empty() || members.is_empty() {
            return Ok(());
        }
        let normalized = self
            .catalog
            .normalize_tags(tags.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if normalized.is_empty() {
            return Ok(());
        }
        let layers: Vec<usize> = self
            .catalog
            .matching_layers(&normalized)
            .into_iter()
            .filter(|&index| self.selected[index])
            .collect();
        if layers.is_empty() {
            return Ok(());
        }
        let relation_type = tags
            .iter()
            .find(|(key, _)| key == "type")
            .map(|(_, value)| value.as_str())
            .unwrap_or("");
        let is_multipolygon = relation_type == "multipolygon" || relation_type == "boundary";
        self.relations.push(RelationRecord {
            members: members
                .into_iter()
                .map(|(member_type, id)| RelationMemberRef { member_type, id })
                .collect(),
            layers,
            is_multipolygon,
        });
        Ok(())
    }
}

pub fn collect_relations(
    input: &Path,
    catalog: &Catalog,
    selected_layers: &[usize],
) -> Result<RelationMetadata> {
    let mut selected = vec![false; catalog.layers.len()];
    for &index in selected_layers {
        selected[index] = true;
    }
    let mut collector = RelationCollector {
        catalog,
        selected: &selected,
        relations: Vec::new(),
    };
    read_relations(input, &mut collector)?;

    let mut sorted_layers = selected_layers.to_vec();
    sorted_layers.sort_unstable();
    sorted_layers.dedup();

    let mut metadata = RelationMetadata {
        selected_layers: sorted_layers,
        relations: collector.relations,
        ..Default::default()
    };
    for relation in &metadata.relations {
        for member in &relation.members {
            match member.member_type {
                MemberType::Way => {
                    metadata.needed_way_ids.insert(member.id);
                    if relation.is_multipolygon {
                        metadata.multipolygon_way_ids.insert(member.id);
                    }
                }
                MemberType::Node => {
                    metadata.needed_node_ids.insert(member.id);
                }
                MemberType::Relation => {}
            }
        }
    }
    Ok(metadata)
}

fn sorted_layers(selected_layers: &[usize]) -> Vec<usize> {
    let mut layers = selected_layers.to_vec();
    layers.sort_unstable();
    layers.dedup();
    layers
}

impl RelationMetadata {
    pub fn write_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        let temp_path = path.with_file_name(format!(
            ".{}.tmp",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("relations")
        ));
        let file = File::create(&temp_path)
            .with_context(|| format!("create {}", temp_path.display()))?;
        let mut writer = BufWriter::new(file);
        let result = (|| -> Result<()> {
            writer.write_all(CACHE_MAGIC)?;
            writer.write_all(&(self.selected_layers.len() as u32).to_le_bytes())?;
            for &layer in &self.selected_layers {
                writer.write_all(&(layer as u32).to_le_bytes())?;
            }
            writer.write_all(&(self.relations.len() as u64).to_le_bytes())?;
            for relation in &self.relations {
                writer.write_all(&[u8::from(relation.is_multipolygon)])?;
                writer.write_all(&(relation.layers.len() as u32).to_le_bytes())?;
                for &layer in &relation.layers {
                    writer.write_all(&(layer as u32).to_le_bytes())?;
                }
                writer.write_all(&(relation.members.len() as u32).to_le_bytes())?;
                for member in &relation.members {
                    let kind = match member.member_type {
                        MemberType::Node => 0u8,
                        MemberType::Way => 1u8,
                        MemberType::Relation => 2u8,
                    };
                    writer.write_all(&[kind])?;
                    writer.write_all(&member.id.to_le_bytes())?;
                }
            }
            writer.flush()?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
        drop(writer);
        fs::rename(&temp_path, path)
            .with_context(|| format!("rename {} to {}", temp_path.display(), path.display()))?;
        Ok(())
    }

    pub fn read_from(path: &Path, selected_layers: &[usize]) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut reader = BufReader::new(file);
        let mut magic = [0u8; 8];
        reader
            .read_exact(&mut magic)
            .with_context(|| format!("read header of {}", path.display()))?;
        if &magic != CACHE_MAGIC {
            bail!("invalid relation cache {}", path.display());
        }
        let layer_count = read_u32(&mut reader)? as usize;
        let mut cached_layers = Vec::with_capacity(layer_count);
        for _ in 0..layer_count {
            cached_layers.push(read_u32(&mut reader)? as usize);
        }
        let expected = sorted_layers(selected_layers);
        if cached_layers != expected {
            bail!(
                "relation cache {} was built for a different --layers selection; rebuild it",
                path.display()
            );
        }
        let relation_count = read_u64(&mut reader)? as usize;
        let mut relations = Vec::with_capacity(relation_count);
        for _ in 0..relation_count {
            let mut flag = [0u8; 1];
            reader.read_exact(&mut flag)?;
            let is_multipolygon = flag[0] != 0;
            let layers_count = read_u32(&mut reader)? as usize;
            let mut layers = Vec::with_capacity(layers_count);
            for _ in 0..layers_count {
                layers.push(read_u32(&mut reader)? as usize);
            }
            let member_count = read_u32(&mut reader)? as usize;
            let mut members = Vec::with_capacity(member_count);
            for _ in 0..member_count {
                let mut kind = [0u8; 1];
                reader.read_exact(&mut kind)?;
                let member_type = match kind[0] {
                    0 => MemberType::Node,
                    1 => MemberType::Way,
                    2 => MemberType::Relation,
                    other => bail!("invalid relation member type {other} in {}", path.display()),
                };
                let mut id_bytes = [0u8; 8];
                reader.read_exact(&mut id_bytes)?;
                members.push(RelationMemberRef {
                    member_type,
                    id: i64::from_le_bytes(id_bytes),
                });
            }
            relations.push(RelationRecord {
                members,
                layers,
                is_multipolygon,
            });
        }
        let mut metadata = RelationMetadata {
            selected_layers: expected,
            relations,
            ..Default::default()
        };
        for relation in &metadata.relations {
            for member in &relation.members {
                match member.member_type {
                    MemberType::Way => {
                        metadata.needed_way_ids.insert(member.id);
                        if relation.is_multipolygon {
                            metadata.multipolygon_way_ids.insert(member.id);
                        }
                    }
                    MemberType::Node => {
                        metadata.needed_node_ids.insert(member.id);
                    }
                    MemberType::Relation => {}
                }
            }
        }
        Ok(metadata)
    }

    pub fn load_or_build(
        input: &Path,
        cache_path: Option<&Path>,
        catalog: &Catalog,
        selected_layers: &[usize],
    ) -> Result<Self> {
        if let Some(path) = cache_path
            && path.is_file()
        {
            return Self::read_from(path, selected_layers);
        }
        let metadata = collect_relations(input, catalog, selected_layers)?;
        if let Some(path) = cache_path {
            metadata.write_to(path)?;
        }
        Ok(metadata)
    }
}

pub fn cache_matches(path: &Path, selected_layers: &[usize]) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut magic = [0u8; 8];
    if reader.read_exact(&mut magic).is_err() {
        return Ok(false);
    }
    if &magic != CACHE_MAGIC {
        return Ok(false);
    }
    let layer_count = match read_u32(&mut reader) {
        Ok(value) => value as usize,
        Err(_) => return Ok(false),
    };
    let mut cached_layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        match read_u32(&mut reader) {
            Ok(value) => cached_layers.push(value as usize),
            Err(_) => return Ok(false),
        }
    }
    Ok(cached_layers == sorted_layers(selected_layers))
}

fn read_u32<R: Read>(reader: &mut R) -> std::io::Result<u32> {
    let mut bytes = [0u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64<R: Read>(reader: &mut R) -> std::io::Result<u64> {
    let mut bytes = [0u8; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn cache_round_trips_relation_layers_and_members() {
        let path = env::temp_dir().join(format!(
            "osm-relations-test-{}-{}.bin",
            std::process::id(),
            "roundtrip"
        ));
        let metadata = RelationMetadata {
            selected_layers: vec![1, 4],
            relations: vec![RelationRecord {
                members: vec![
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 10,
                    },
                    RelationMemberRef {
                        member_type: MemberType::Node,
                        id: 20,
                    },
                ],
                layers: vec![4],
                is_multipolygon: true,
            }],
            ..Default::default()
        };
        metadata.write_to(&path).unwrap();
        assert!(cache_matches(&path, &[4, 1]).unwrap());
        assert!(!cache_matches(&path, &[1]).unwrap());
        let loaded = RelationMetadata::read_from(&path, &[1, 4]).unwrap();
        assert_eq!(loaded.relations.len(), 1);
        assert_eq!(loaded.relations[0].layers, vec![4]);
        assert_eq!(loaded.relations[0].members.len(), 2);
        assert!(loaded.needed_way_ids.contains(&10));
        assert!(loaded.multipolygon_way_ids.contains(&10));
        assert!(loaded.needed_node_ids.contains(&20));
        fs::remove_file(path).unwrap();
    }
}
