use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::osm::MemberType;
use crate::pipeline::Geometry;
use crate::relations::{RelationMemberRef, RelationRecord};

const WAY_SPOOL_PARTITIONS: usize = 256;
const WRITE_BUFFER_BYTES: usize = 64 * 1024;
const READ_BUFFER_BYTES: usize = 1024 * 1024;
const RECORD_HEADER_BYTES: usize = 8 + 1 + 4 + 8 + 8 + 4;

#[derive(Debug, Clone)]
struct WayData {
    start_ref: i64,
    end_ref: i64,
    node_count: usize,
    points: Vec<(f64, f64)>,
    polygon: bool,
}

pub(crate) struct RelationWayIndex {
    entries: Vec<(i64, u32)>,
}

impl RelationWayIndex {
    pub(crate) fn new(relations: &[RelationRecord]) -> Result<Self> {
        let total: usize = relations
            .iter()
            .map(|relation| {
                relation
                    .members
                    .iter()
                    .filter(|member| member.member_type == MemberType::Way)
                    .count()
            })
            .sum();
        let mut entries = Vec::with_capacity(total);
        for (relation_index, relation) in relations.iter().enumerate() {
            let relation_index =
                u32::try_from(relation_index).context("too many relations for way index")?;
            for member in &relation.members {
                if member.member_type == MemberType::Way {
                    entries.push((member.id, relation_index));
                }
            }
        }
        entries.sort_unstable_by_key(|&(way_id, _)| way_id);
        Ok(Self { entries })
    }

    pub(crate) fn contains(&self, way_id: i64) -> bool {
        self.entries
            .binary_search_by_key(&way_id, |&(id, _)| id)
            .is_ok()
    }

    pub(crate) fn relations_for_way(&self, way_id: i64) -> &[(i64, u32)] {
        let start = self.entries.partition_point(|&(id, _)| id < way_id);
        let end = self.entries.partition_point(|&(id, _)| id <= way_id);
        &self.entries[start..end]
    }
}

pub(crate) struct RelationWaySpool {
    root: PathBuf,
    writers: Vec<BufWriter<File>>,
    scratch: Vec<u8>,
}

impl RelationWaySpool {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root).with_context(|| format!("create {}", root.display()))?;
        let mut writers = Vec::with_capacity(WAY_SPOOL_PARTITIONS);
        for partition in 0..WAY_SPOOL_PARTITIONS {
            let path = partition_path(root, partition);
            let file =
                File::create(&path).with_context(|| format!("create {}", path.display()))?;
            writers.push(BufWriter::with_capacity(WRITE_BUFFER_BYTES, file));
        }
        Ok(Self {
            root: root.to_path_buf(),
            writers,
            scratch: Vec::new(),
        })
    }

    pub(crate) fn append(
        &mut self,
        relation_index: u32,
        way_id: i64,
        refs: &[i64],
        points: &[(f64, f64)],
        polygon: bool,
    ) -> Result<()> {
        let partition = relation_index as usize % WAY_SPOOL_PARTITIONS;
        let node_count =
            u32::try_from(refs.len()).context("way node count does not fit in relation spool")?;
        let point_count = u32::try_from(points.len())
            .context("way point count does not fit in relation spool")?;
        let start_ref = refs.first().copied().unwrap_or(0);
        let end_ref = refs.last().copied().unwrap_or(0);
        self.scratch.clear();
        self.scratch.extend_from_slice(&relation_index.to_le_bytes());
        self.scratch.extend_from_slice(&way_id.to_le_bytes());
        self.scratch.push(u8::from(polygon));
        self.scratch.extend_from_slice(&node_count.to_le_bytes());
        self.scratch.extend_from_slice(&start_ref.to_le_bytes());
        self.scratch.extend_from_slice(&end_ref.to_le_bytes());
        self.scratch.extend_from_slice(&point_count.to_le_bytes());
        for &(x, y) in points {
            self.scratch.extend_from_slice(&x.to_le_bytes());
            self.scratch.extend_from_slice(&y.to_le_bytes());
        }
        self.writers[partition]
            .write_all(&self.scratch)
            .with_context(|| {
                format!(
                    "append relation way spool {}",
                    partition_path(&self.root, partition).display()
                )
            })
    }

    fn finish(mut self) -> Result<PathBuf> {
        for (partition, writer) in self.writers.iter_mut().enumerate() {
            writer.flush().with_context(|| {
                format!(
                    "flush relation way spool {}",
                    partition_path(&self.root, partition).display()
                )
            })?;
        }
        Ok(self.root)
    }
}

fn partition_path(root: &Path, partition: usize) -> PathBuf {
    root.join(format!("ways-{partition:03}.bin"))
}

fn read_partition(path: &Path) -> Result<HashMap<u32, Vec<(i64, WayData)>>> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(READ_BUFFER_BYTES, file);
    let mut grouped: HashMap<u32, Vec<(i64, WayData)>> = HashMap::new();
    loop {
        let mut relation_bytes = [0u8; 4];
        match reader.read_exact(&mut relation_bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        }
        let relation_index = u32::from_le_bytes(relation_bytes);
        let mut header = [0u8; RECORD_HEADER_BYTES];
        reader
            .read_exact(&mut header)
            .with_context(|| format!("read record header from {}", path.display()))?;
        let way_id = i64::from_le_bytes(header[0..8].try_into().expect("way id width"));
        let polygon = header[8] != 0;
        let node_count =
            u32::from_le_bytes(header[9..13].try_into().expect("node count width")) as usize;
        let start_ref = i64::from_le_bytes(header[13..21].try_into().expect("start ref width"));
        let end_ref = i64::from_le_bytes(header[21..29].try_into().expect("end ref width"));
        let point_count = u32::from_le_bytes(
            header[29..33].try_into().expect("point count width"),
        ) as usize;
        let mut points = Vec::with_capacity(point_count);
        let mut point_bytes = [0u8; 16];
        for _ in 0..point_count {
            reader
                .read_exact(&mut point_bytes)
                .with_context(|| format!("read way points from {}", path.display()))?;
            points.push((
                f64::from_le_bytes(point_bytes[0..8].try_into().expect("x width")),
                f64::from_le_bytes(point_bytes[8..16].try_into().expect("y width")),
            ));
        }
        grouped.entry(relation_index).or_default().push((
            way_id,
            WayData {
                start_ref,
                end_ref,
                node_count,
                points,
                polygon,
            },
        ));
    }
    Ok(grouped)
}

pub(crate) fn emit_relation_geometries<F>(
    relations: &[RelationRecord],
    node_coords: &HashMap<i64, (f64, f64)>,
    spool: RelationWaySpool,
    verbose: u8,
    mut emit: F,
) -> Result<()>
where
    F: FnMut(&Geometry, &[usize]) -> Result<()>,
{
    let root = spool.finish()?;
    let mut partition_relations: Vec<Vec<u32>> = vec![Vec::new(); WAY_SPOOL_PARTITIONS];
    for relation_index in 0..relations.len() {
        let relation_index =
            u32::try_from(relation_index).context("too many relations for way spool")?;
        partition_relations[relation_index as usize % WAY_SPOOL_PARTITIONS]
            .push(relation_index);
    }
    let mut ways: HashMap<i64, WayData> = HashMap::new();
    for (partition, relation_indices) in partition_relations.into_iter().enumerate() {
        let path = partition_path(&root, partition);
        let mut grouped = read_partition(&path)?;
        let _ = fs::remove_file(&path);
        for relation_index in relation_indices {
            ways.clear();
            if let Some(records) = grouped.remove(&relation_index) {
                for (way_id, way) in records {
                    ways.insert(way_id, way);
                }
            }
            emit_relation(
                &relations[relation_index as usize],
                &ways,
                node_coords,
                verbose,
                &mut emit,
            )?;
        }
    }
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn emit_relation<F>(
    relation: &RelationRecord,
    relation_ways: &HashMap<i64, WayData>,
    node_coords: &HashMap<i64, (f64, f64)>,
    verbose: u8,
    emit: &mut F,
) -> Result<()>
where
    F: FnMut(&Geometry, &[usize]) -> Result<()>,
{
    if relation.is_multipolygon {
        let rings = assemble_rings(&relation.members, relation_ways);
        if !rings.is_empty() {
            let geometry = Geometry::Polygon(rings);
            emit(&geometry, &relation.layers)?;
        } else if verbose > 1 {
            eprintln!("DEBUG: skipping multipolygon relation without closed rings");
        }
        return Ok(());
    }
    for member in &relation.members {
        let geometry = match member.member_type {
            MemberType::Node => node_coords
                .get(&member.id)
                .map(|&point| Geometry::Point(point)),
            MemberType::Way => relation_ways.get(&member.id).map(|way| {
                if way.polygon {
                    Geometry::Polygon(vec![way.points.clone()])
                } else {
                    Geometry::Line(way.points.clone())
                }
            }),
            MemberType::Relation => None,
        };
        if let Some(geometry) = geometry {
            emit(&geometry, &relation.layers)?;
        }
    }
    Ok(())
}

fn assemble_rings(
    members: &[RelationMemberRef],
    ways: &HashMap<i64, WayData>,
) -> Vec<Vec<(f64, f64)>> {
    let mut remaining: Vec<WayData> = members
        .iter()
        .filter(|member| member.member_type == MemberType::Way)
        .filter_map(|member| ways.get(&member.id).cloned())
        .collect();
    let mut rings = Vec::new();
    while let Some(mut current) = remaining.pop() {
        loop {
            if current.node_count >= 2 && current.start_ref == current.end_ref {
                break;
            }
            let tail = current.end_ref;
            let position = remaining.iter().position(|candidate| {
                candidate.start_ref == tail || candidate.end_ref == tail
            });
            let Some(index) = position else {
                break;
            };
            let mut candidate = remaining.swap_remove(index);
            if candidate.end_ref == tail {
                candidate.points.reverse();
                std::mem::swap(&mut candidate.start_ref, &mut candidate.end_ref);
            }
            current.node_count += candidate.node_count.saturating_sub(1);
            current.points.extend(candidate.points.into_iter().skip(1));
            current.end_ref = candidate.end_ref;
        }
        if current.node_count >= 4 && current.start_ref == current.end_ref {
            rings.push(current.points);
        }
    }
    rings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn way_index_finds_all_relations_for_a_way() {
        let relations = vec![
            RelationRecord {
                members: vec![
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 30,
                    },
                    RelationMemberRef {
                        member_type: MemberType::Node,
                        id: 40,
                    },
                ],
                layers: vec![1],
                is_multipolygon: false,
            },
            RelationRecord {
                members: vec![
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 10,
                    },
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 30,
                    },
                ],
                layers: vec![2],
                is_multipolygon: true,
            },
        ];
        let index = RelationWayIndex::new(&relations).unwrap();
        assert!(index.contains(30));
        assert!(!index.contains(20));
        let found: Vec<u32> = index
            .relations_for_way(30)
            .iter()
            .map(|&(_, relation)| relation)
            .collect();
        assert_eq!(found, vec![0, 1]);
    }

    #[test]
    fn spool_round_trips_relation_ways_and_node_members() {
        let temp = tempfile::tempdir().unwrap();
        let relations = vec![
            RelationRecord {
                members: vec![
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 1,
                    },
                    RelationMemberRef {
                        member_type: MemberType::Way,
                        id: 2,
                    },
                ],
                layers: vec![7],
                is_multipolygon: true,
            },
            RelationRecord {
                members: vec![RelationMemberRef {
                    member_type: MemberType::Node,
                    id: 99,
                }],
                layers: vec![8],
                is_multipolygon: false,
            },
        ];
        let mut spool = RelationWaySpool::new(temp.path()).unwrap();
        spool
            .append(
                0,
                1,
                &[10, 11, 12],
                &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                false,
            )
            .unwrap();
        spool
            .append(0, 2, &[12, 10], &[(1.0, 1.0), (0.0, 0.0)], false)
            .unwrap();
        let mut node_coords = HashMap::new();
        node_coords.insert(99, (3.5, 4.5));
        let mut emitted = Vec::new();
        emit_relation_geometries(&relations, &node_coords, spool, 0, |geometry, layers| {
            emitted.push((layers.to_vec(), format!("{geometry:?}")));
            Ok(())
        })
        .unwrap();
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[0].0, vec![7]);
        assert!(emitted[0].1.contains("Polygon"));
        assert_eq!(emitted[1].0, vec![8]);
        assert!(emitted[1].1.contains("Point((3.5, 4.5))"));
    }

    #[test]
    fn assemble_rings_joins_and_orients_open_ways() {
        let members = vec![
            RelationMemberRef {
                member_type: MemberType::Way,
                id: 1,
            },
            RelationMemberRef {
                member_type: MemberType::Way,
                id: 2,
            },
            RelationMemberRef {
                member_type: MemberType::Way,
                id: 3,
            },
        ];
        let mut ways = HashMap::new();
        ways.insert(
            1,
            WayData {
                start_ref: 1,
                end_ref: 2,
                node_count: 2,
                points: vec![(0.0, 0.0), (1.0, 0.0)],
                polygon: false,
            },
        );
        ways.insert(
            2,
            WayData {
                start_ref: 3,
                end_ref: 2,
                node_count: 2,
                points: vec![(1.0, 1.0), (1.0, 0.0)],
                polygon: false,
            },
        );
        ways.insert(
            3,
            WayData {
                start_ref: 3,
                end_ref: 1,
                node_count: 2,
                points: vec![(1.0, 1.0), (0.0, 0.0)],
                polygon: false,
            },
        );
        let rings = assemble_rings(&members, &ways);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].len(), 4);
        assert_eq!(rings[0].first(), rings[0].last());
        let mut corners: Vec<(i64, i64)> = rings[0]
            .iter()
            .map(|&(x, y)| ((x * 10.0) as i64, (y * 10.0) as i64))
            .collect();
        corners.sort_unstable();
        assert_eq!(corners, vec![(0, 0), (10, 0), (10, 10), (10, 10)]);
    }
}
