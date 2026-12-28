//! Track B: Content-Addressed Prolly Tree (Probabilistic B-Tree) for `memvault` v0.5.
//!
//! Stores compacted `TreeNode`s keyed by `(scope, level, start_seq)` in a
//! history-independent Merkle Search Tree where every internal node carries
//! both its BLAKE3 content hash and the `TreeMeasure` monoid of its subtree.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::tree::TreeMeasure;

pub type Hash32 = [u8; 32];

/// Format a 32-byte BLAKE3 hash as lowercase hex without adding a hex crate.
pub fn hash_to_hex(hash: &Hash32) -> String {
    let mut s = String::with_capacity(64);
    for b in hash {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Parse a 64-char hex string into a `Hash32`.
pub fn hex_to_hash(hex: &str) -> Option<Hash32> {
    let hex = hex.trim();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Sorted key for `TreeNode` entries in the Prolly Tree.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProllyKey {
    pub scope: String,
    pub level: u32,
    pub start_seq: u32,
}

/// Leaf payload stored in a Prolly chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProllyEntry {
    pub key: ProllyKey,
    pub span: u32,
    pub summary: String,
    pub updated_at: String,
    pub measure: TreeMeasure,
}

/// Pointer from an internal node to a child chunk, carrying the child's
/// BLAKE3 hash and aggregated `TreeMeasure` monoid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildRef {
    pub max_key: ProllyKey,
    pub hash: Hash32,
    pub measure: TreeMeasure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProllyNode {
    Leaf {
        entries: Vec<ProllyEntry>,
        measure: TreeMeasure,
    },
    Internal {
        children: Vec<ChildRef>,
        measure: TreeMeasure,
    },
}

impl ProllyNode {
    pub fn measure(&self) -> TreeMeasure {
        match self {
            ProllyNode::Leaf { measure, .. } => *measure,
            ProllyNode::Internal { measure, .. } => *measure,
        }
    }

    pub fn max_key(&self) -> Option<&ProllyKey> {
        match self {
            ProllyNode::Leaf { entries, .. } => entries.last().map(|e| &e.key),
            ProllyNode::Internal { children, .. } => children.last().map(|c| &c.max_key),
        }
    }
}

/// Content-addressed chunk store.
pub trait ChunkStore {
    fn put(&mut self, node: &ProllyNode) -> Hash32;
    fn get(&self, hash: &Hash32) -> Option<ProllyNode>;
}

#[derive(Debug, Default, Clone)]
pub struct MemoryChunkStore {
    chunks: HashMap<Hash32, ProllyNode>,
}

impl ChunkStore for MemoryChunkStore {
    fn put(&mut self, node: &ProllyNode) -> Hash32 {
        let bytes = serde_json::to_vec(node).expect("ProllyNode serialization is infallible");
        let hash: Hash32 = *blake3::hash(&bytes).as_bytes();
        self.chunks.entry(hash).or_insert_with(|| node.clone());
        hash
    }

    fn get(&self, hash: &Hash32) -> Option<ProllyNode> {
        self.chunks.get(hash).cloned()
    }
}

/// Disk-backed content-addressed chunk store (`_tree/chunks/<hex>.json` + `_tree/root.hash`).
#[derive(Debug, Clone)]
pub struct FsChunkStore {
    root_dir: PathBuf,
}

impl FsChunkStore {
    pub fn new(tree_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: tree_dir.into(),
        }
    }

    fn chunks_dir(&self) -> PathBuf {
        self.root_dir.join("chunks")
    }

    fn chunk_path(&self, hash: &Hash32) -> PathBuf {
        self.chunks_dir().join(format!("{}.json", hash_to_hex(hash)))
    }

    pub fn root_hash_path(&self) -> PathBuf {
        self.root_dir.join("root.hash")
    }

    pub fn write_root(&self, hash: &Hash32) -> std::io::Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        fs::write(self.root_hash_path(), format!("{}\n", hash_to_hex(hash)))
    }

    pub fn read_root(&self) -> Option<Hash32> {
        let text = fs::read_to_string(self.root_hash_path()).ok()?;
        hex_to_hash(&text)
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn head_path(&self) -> PathBuf {
        self.root_dir.join("HEAD")
    }

    pub fn write_head(&self, hash: &Hash32) -> std::io::Result<()> {
        self.write_root(hash)?;
        fs::write(self.head_path(), format!("{}\n", hash_to_hex(hash)))
    }

    pub fn read_head(&self) -> Option<Hash32> {
        if let Ok(text) = fs::read_to_string(self.head_path()) {
            if let Some(h) = hex_to_hash(&text) {
                return Some(h);
            }
        }
        self.read_root()
    }

    pub fn has_chunk(&self, hash: &Hash32) -> bool {
        self.chunk_path(hash).exists()
    }

    pub fn get_raw(&self, hash: &Hash32) -> Option<Vec<u8>> {
        fs::read(self.chunk_path(hash)).ok()
    }

    /// Store raw chunk bytes after verifying they deserialize as a `ProllyNode`.
    /// Returns the verified BLAKE3 hash of `bytes`.
    pub fn put_raw(&mut self, bytes: &[u8]) -> std::io::Result<Hash32> {
        let _: ProllyNode = serde_json::from_slice(bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let hash: Hash32 = *blake3::hash(bytes).as_bytes();
        let path = self.chunk_path(&hash);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, bytes)?;
        }
        Ok(hash)
    }

    pub fn chunk_count(&self) -> usize {
        let Ok(rd) = fs::read_dir(self.chunks_dir()) else {
            return 0;
        };
        rd.filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count()
    }
}

impl ChunkStore for FsChunkStore {
    fn put(&mut self, node: &ProllyNode) -> Hash32 {
        let bytes = serde_json::to_vec(node).expect("ProllyNode serialization is infallible");
        let hash: Hash32 = *blake3::hash(&bytes).as_bytes();
        let path = self.chunk_path(&hash);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&path, bytes);
        }
        hash
    }

    fn get(&self, hash: &Hash32) -> Option<ProllyNode> {
        let bytes = fs::read(self.chunk_path(hash)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Parameters controlling content-defined chunk boundaries.
#[derive(Debug, Clone, Copy)]
pub struct ChunkConfig {
    /// Power-of-two target fanout/chunk size (e.g. 16 => mask 0x0F).
    pub target_fanout: usize,
    pub min_chunk: usize,
    pub max_chunk: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            target_fanout: 16,
            min_chunk: 4,
            max_chunk: 64,
        }
    }
}

impl ChunkConfig {
    /// History-independent boundary predicate derived solely from the key's BLAKE3 hash.
    fn is_boundary(&self, key: &ProllyKey, current_len: usize) -> bool {
        if current_len < self.min_chunk {
            return false;
        }
        if current_len >= self.max_chunk {
            return true;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(key.scope.as_bytes());
        hasher.update(&key.level.to_le_bytes());
        hasher.update(&key.start_seq.to_le_bytes());
        let h = hasher.finalize();
        let low = u64::from_le_bytes(h.as_bytes()[0..8].try_into().unwrap());
        let mask = (self.target_fanout.next_power_of_two() - 1) as u64;
        (low & mask) == 0
    }
}

/// Build a history-independent Prolly Tree from an arbitrary (unsorted) list of entries.
/// Returns `None` if `entries` is empty, or `Some(root_hash)` otherwise.
pub fn build_prolly_tree<S: ChunkStore>(
    mut entries: Vec<ProllyEntry>,
    cfg: ChunkConfig,
    store: &mut S,
) -> Option<Hash32> {
    if entries.is_empty() {
        return None;
    }
    // Sort and deduplicate by key (keeping the newest `updated_at` on collision).
    entries.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.updated_at.cmp(&b.updated_at)));
    let mut deduped: Vec<ProllyEntry> = Vec::with_capacity(entries.len());
    for e in entries {
        if let Some(last) = deduped.last_mut() {
            if last.key == e.key {
                *last = e;
                continue;
            }
        }
        deduped.push(e);
    }

    // Level 0: chunk sorted entries into content-defined Leaf nodes.
    let mut current_level: Vec<ChildRef> = Vec::new();
    let mut buf: Vec<ProllyEntry> = Vec::new();
    for entry in deduped {
        let key_copy = entry.key.clone();
        buf.push(entry);
        if cfg.is_boundary(&key_copy, buf.len()) {
            current_level.push(flush_leaf(&mut buf, store));
        }
    }
    if !buf.is_empty() {
        current_level.push(flush_leaf(&mut buf, store));
    }

    // Build internal levels bottom-up until a single root chunk remains.
    while current_level.len() > 1 {
        let mut next_level: Vec<ChildRef> = Vec::new();
        let mut cbuf: Vec<ChildRef> = Vec::new();
        for child in current_level {
            let key_copy = child.max_key.clone();
            cbuf.push(child);
            if cfg.is_boundary(&key_copy, cbuf.len()) {
                next_level.push(flush_internal(&mut cbuf, store));
            }
        }
        if !cbuf.is_empty() {
            next_level.push(flush_internal(&mut cbuf, store));
        }
        current_level = next_level;
    }

    Some(current_level[0].hash)
}

fn flush_leaf<S: ChunkStore>(buf: &mut Vec<ProllyEntry>, store: &mut S) -> ChildRef {
    let entries = std::mem::take(buf);
    let measure = entries
        .iter()
        .fold(TreeMeasure::default(), |acc, e| acc.combine(e.measure));
    let max_key = entries.last().unwrap().key.clone();
    let node = ProllyNode::Leaf { entries, measure };
    let hash = store.put(&node);
    ChildRef {
        max_key,
        hash,
        measure,
    }
}

fn flush_internal<S: ChunkStore>(buf: &mut Vec<ChildRef>, store: &mut S) -> ChildRef {
    let children = std::mem::take(buf);
    let measure = children
        .iter()
        .fold(TreeMeasure::default(), |acc, c| acc.combine(c.measure));
    let max_key = children.last().unwrap().max_key.clone();
    let node = ProllyNode::Internal { children, measure };
    let hash = store.put(&node);
    ChildRef {
        max_key,
        hash,
        measure,
    }
}

/// Result of an O(log n) Merkle diff between `local_root` and `remote_root`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProllyDiff {
    pub added_or_updated: Vec<ProllyEntry>,
    pub removed_keys: Vec<ProllyKey>,
    pub chunks_skipped: usize,
    #[serde(default)]
    pub missing_chunk_hashes: Vec<String>,
}

/// Collect chunk hashes reachable from `root` that are absent from `store`.
pub fn missing_chunks<S: ChunkStore>(root: &Hash32, store: &S) -> Vec<Hash32> {
    let mut missing = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = vec![*root];
    while let Some(h) = stack.pop() {
        if !visited.insert(h) {
            continue;
        }
        match store.get(&h) {
            Some(ProllyNode::Internal { children, .. }) => {
                for c in children {
                    stack.push(c.hash);
                }
            }
            Some(ProllyNode::Leaf { .. }) => {}
            None => missing.push(h),
        }
    }
    missing.sort();
    missing.dedup();
    missing
}

/// Diff two Prolly roots, skipping any subtrees whose BLAKE3 hashes match.
pub fn diff_roots<S: ChunkStore>(
    local_root: Option<Hash32>,
    remote_root: Option<Hash32>,
    store: &S,
) -> ProllyDiff {
    let mut diff = ProllyDiff::default();
    if local_root == remote_root {
        if local_root.is_some() {
            diff.chunks_skipped += 1;
        }
        return diff;
    }

    let mut local_map: HashMap<ProllyKey, ProllyEntry> = HashMap::new();
    let mut remote_map: HashMap<ProllyKey, ProllyEntry> = HashMap::new();
    let mut shared_hashes = HashSet::new();

    if let (Some(l), Some(r)) = (local_root, remote_root) {
        collect_shared_hashes(&l, &r, store, &mut shared_hashes);
    }
    diff.chunks_skipped = shared_hashes.len();

    if let Some(l) = local_root {
        collect_entries(&l, store, &shared_hashes, &mut local_map);
    }
    if let Some(r) = remote_root {
        collect_entries(&r, store, &shared_hashes, &mut remote_map);
    }

    for (k, remote_entry) in &remote_map {
        match local_map.get(k) {
            Some(local_entry) if local_entry == remote_entry => {}
            _ => diff.added_or_updated.push(remote_entry.clone()),
        }
    }
    for k in local_map.keys() {
        if !remote_map.contains_key(k) {
            diff.removed_keys.push(k.clone());
        }
    }
    if let Some(r) = remote_root {
        diff.missing_chunk_hashes = missing_chunks(&r, store)
            .into_iter()
            .map(|h| hash_to_hex(&h))
            .collect();
    }
    diff.added_or_updated.sort_by(|a, b| a.key.cmp(&b.key));
    diff.removed_keys.sort();
    diff
}

fn collect_shared_hashes<S: ChunkStore>(
    local_h: &Hash32,
    remote_h: &Hash32,
    store: &S,
    shared: &mut HashSet<Hash32>,
) {
    if local_h == remote_h {
        shared.insert(*local_h);
        return;
    }
    if let (
        Some(ProllyNode::Internal { children: lc, .. }),
        Some(ProllyNode::Internal { children: rc, .. }),
    ) = (store.get(local_h), store.get(remote_h))
    {
        let r_set: HashSet<Hash32> = rc.iter().map(|c| c.hash).collect();
        for c in &lc {
            if r_set.contains(&c.hash) {
                shared.insert(c.hash);
            }
        }
    }
}

fn collect_entries<S: ChunkStore>(
    hash: &Hash32,
    store: &S,
    skip: &HashSet<Hash32>,
    out: &mut HashMap<ProllyKey, ProllyEntry>,
) {
    if skip.contains(hash) {
        return;
    }
    match store.get(hash) {
        Some(ProllyNode::Leaf { entries, .. }) => {
            for e in entries {
                out.insert(e.key.clone(), e);
            }
        }
        Some(ProllyNode::Internal { children, .. }) => {
            for c in children {
                collect_entries(&c.hash, store, skip, out);
            }
        }
        None => {}
    }
}

/// Read all `ProllyEntry` leaves reachable from `root`.
pub fn collect_all_entries<S: ChunkStore>(root: &Hash32, store: &S) -> Vec<ProllyEntry> {
    let mut map = HashMap::new();
    let skip = HashSet::new();
    collect_entries(root, store, &skip, &mut map);
    let mut out: Vec<ProllyEntry> = map.into_values().collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(seq: u32, summary: &str) -> ProllyEntry {
        ProllyEntry {
            key: ProllyKey {
                scope: "project:memvault".into(),
                level: 0,
                start_seq: seq,
            },
            span: 1,
            summary: summary.into(),
            updated_at: "2026-12-27T12:00:00Z".into(),
            measure: TreeMeasure {
                token_count: 10,
                min_ts: 1000 + seq as i64,
                max_ts: 1000 + seq as i64,
                live_fact_count: 1,
                tag_bloom: 1u64 << (seq % 64),
            },
        }
    }

    #[test]
    fn prolly_tree_is_history_independent() {
        let mut store = MemoryChunkStore::default();
        let cfg = ChunkConfig {
            target_fanout: 4,
            min_chunk: 2,
            max_chunk: 8,
        };

        let forward: Vec<ProllyEntry> = (0..32).map(|i| mk_entry(i, &format!("s{i}"))).collect();
        let mut reversed = forward.clone();
        reversed.reverse();

        let root_a = build_prolly_tree(forward, cfg, &mut store).unwrap();
        let root_b = build_prolly_tree(reversed, cfg, &mut store).unwrap();

        assert_eq!(root_a, root_b);
        let root_node = store.get(&root_a).unwrap();
        assert_eq!(root_node.measure().live_fact_count, 32);
    }

    #[test]
    fn merkle_diff_skips_unchanged_subtrees() {
        let mut store = MemoryChunkStore::default();
        let cfg = ChunkConfig {
            target_fanout: 4,
            min_chunk: 2,
            max_chunk: 8,
        };

        let v1: Vec<ProllyEntry> = (0..40).map(|i| mk_entry(i, &format!("s{i}"))).collect();
        let mut v2 = v1.clone();
        v2[17].summary = "updated summary 17".into();

        let r1 = build_prolly_tree(v1, cfg, &mut store);
        let r2 = build_prolly_tree(v2, cfg, &mut store);
        assert_ne!(r1, r2);

        let diff = diff_roots(r1, r2, &store);
        assert_eq!(diff.added_or_updated.len(), 1);
        assert_eq!(diff.added_or_updated[0].key.start_seq, 17);
        assert!(diff.removed_keys.is_empty());
        assert!(diff.chunks_skipped >= 1);
    }

    #[test]
    fn fs_chunk_store_round_trips_root_and_chunks() {
        let dir = std::env::temp_dir().join(format!(
            "memvault-prolly-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let mut store = FsChunkStore::new(&dir);
        let entries: Vec<ProllyEntry> = (0..6).map(|i| mk_entry(i, &format!("s{i}"))).collect();
        let root = build_prolly_tree(entries, ChunkConfig::default(), &mut store).unwrap();
        store.write_root(&root).unwrap();

        let reread = store.read_root().unwrap();
        assert_eq!(reread, root);
        assert!(store.get(&reread).is_some());
        let _ = fs::remove_dir_all(&dir);
    }
}
