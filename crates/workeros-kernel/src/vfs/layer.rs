//! Layers: file system trees as bytes, for images and for saving.
//!
//! A layer lists what differs from the tree below it: new or changed files,
//! directories and links, and removed paths. An image is a layer over an empty
//! tree. A saved system is a layer over its image, so it stays small and keeps
//! working when the image is updated. File contents are not in the layer: it names
//! them by hash, and they are loaded when first used.
//!
//! Format: `WOL1`, then records in path order. Each is a type byte, a path, and:
//! directory: mode; file: mode, mtime, size, chunk hashes; symbolic link: target;
//! hard link: the path of the same file; removed: nothing.

use super::*;

const MAGIC: &[u8; 4] = b"WOL1";

/// Kept in memory only, or provided by the kernel itself.
const NOT_SAVED: [&str; 3] = ["/dev", "/proc", "/tmp"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Dir { mode: u32 },
    File { mode: u32, mtime: u64, size: u64, chunks: Vec<Hash> },
    Symlink(String),
    Hardlink(String),
}

/// A tree that later layers are compared with.
#[derive(Debug, Default)]
pub struct Base(BTreeMap<String, Node>);

impl MemVfs {
    fn nodes(&self) -> BTreeMap<String, Node> {
        let mut out = BTreeMap::new();
        let mut linked: BTreeMap<Ino, String> = BTreeMap::new();
        let mut todo = vec![(String::new(), ROOT_INO)];
        while let Some((dir, ino)) = todo.pop() {
            let Ok(entries) = self.dir_entries(ino) else { continue };
            for (name, &child) in entries {
                let path = format!("{dir}/{name}");
                if NOT_SAVED.contains(&path.as_str()) {
                    continue;
                }
                let Ok(inode) = self.get(child) else { continue };
                let node = match &inode.kind {
                    Kind::Dir { .. } => {
                        todo.push((path.clone(), child));
                        Node::Dir { mode: inode.mode }
                    }
                    Kind::Symlink { target } => Node::Symlink(target.clone()),
                    Kind::File { chunks, size } => match linked.get(&child) {
                        Some(first) => Node::Hardlink(first.clone()),
                        None => {
                            if inode.nlink > 1 {
                                linked.insert(child, path.clone());
                            }
                            Node::File { mode: inode.mode, mtime: inode.mtime, size: *size, chunks: chunks.clone() }
                        }
                    },
                };
                out.insert(path, node);
            }
        }
        out
    }

    /// Remember the current tree as the base for [`MemVfs::layer`].
    pub fn base(&self) -> Base {
        Base(self.nodes())
    }

    /// What differs from `base`, as bytes, and the chunks it refers to.
    pub fn layer(&self, base: &Base) -> (Vec<u8>, BTreeSet<Hash>) {
        let (nodes, base) = (self.nodes(), &base.0);
        let mut out = MAGIC.to_vec();
        let mut used = BTreeSet::new();
        for path in base.keys().filter(|p| !nodes.contains_key(*p)) {
            // Removing a directory removes what is in it.
            let parent = path::split(path).map_or("/", |p| p.0);
            if parent == "/" || nodes.contains_key(parent) {
                out.push(4);
                put_bytes(&mut out, path.as_bytes());
            }
        }
        // Hard links come last, when the files they name exist.
        let links = |n: &Node| matches!(n, Node::Hardlink(_));
        let all = || nodes.iter().filter(|(p, n)| base.get(*p) != Some(n));
        for (path, node) in all().filter(|n| !links(n.1)).chain(all().filter(|n| links(n.1))) {
            let kind = match node {
                Node::Dir { .. } => 0,
                Node::File { .. } => 1,
                Node::Symlink(_) => 2,
                Node::Hardlink(_) => 3,
            };
            out.push(kind);
            put_bytes(&mut out, path.as_bytes());
            match node {
                Node::Dir { mode } => out.extend(mode.to_le_bytes()),
                Node::File { mode, mtime, size, chunks } => {
                    out.extend(mode.to_le_bytes());
                    put_u64(&mut out, *mtime);
                    put_u64(&mut out, *size);
                    chunks.iter().for_each(|h| out.extend(h));
                    used.extend(chunks);
                }
                Node::Symlink(to) | Node::Hardlink(to) => put_bytes(&mut out, to.as_bytes()),
            }
        }
        (out, used)
    }

    /// Put a layer on top of the current tree. The bytes may be damaged or
    /// hostile: anything wrong is an error.
    pub fn apply_layer(&mut self, b: &[u8]) -> SysResult<()> {
        if b.get(..4) != Some(MAGIC) {
            return Err(Errno::Inval);
        }
        let mut p = 4;
        let text = |p: &mut usize| -> SysResult<String> {
            std::str::from_utf8(take_bytes(b, p)?).map(str::to_string).map_err(|_| Errno::Inval)
        };
        while p < b.len() {
            let kind = take_byte(b, &mut p)?;
            let path = text(&mut p)?;
            if !path.starts_with('/') || path == "/" || path::normalize("/", &path) != path {
                return Err(Errno::Inval);
            }
            let keep = kind == 0 && self.lstat(&path).is_ok_and(|m| m.file_type == FileType::Dir);
            if !keep {
                self.remove_path(&path);
            }
            match kind {
                0 => {
                    let ino = if keep { self.lstat(&path)?.ino } else { self.mkdir(&path)? };
                    self.get_mut(ino)?.mode = take_u32(b, &mut p)? & 0o7777;
                }
                1 => {
                    let mode = take_u32(b, &mut p)? & 0o7777;
                    let (mtime, size) = (take_u64(b, &mut p)?, take_u64(b, &mut p)?);
                    if self.used_bytes.saturating_add(size) > self.max_bytes {
                        return Err(Errno::Nospc);
                    }
                    let mut chunks = Vec::new();
                    for _ in 0..size.div_ceil(CHUNK_SIZE as u64) {
                        chunks.push(take_hash(b, &mut p)?);
                    }
                    let (parent, name) = self.resolve_parent(&path)?;
                    let mut inode = Inode::new_file(mtime);
                    chunks.iter().for_each(|h| self.store.incref(h));
                    inode.kind = Kind::File { chunks, size };
                    inode.mode = mode;
                    let ino = self.alloc(inode)?;
                    self.used_bytes += size;
                    if let Kind::Dir { entries } = &mut self.get_mut(parent)?.kind {
                        entries.insert(name.to_string(), ino);
                    }
                }
                2 => {
                    let target = text(&mut p)?;
                    self.symlink(&target, &path)?;
                }
                3 => {
                    let target = text(&mut p)?;
                    self.link(&target, &path)?;
                }
                4 => {}
                _ => return Err(Errno::Inval),
            }
        }
        self.bump();
        Ok(())
    }

    fn remove_path(&mut self, path: &str) {
        let Ok(ino) = self.lstat(path).map(|m| m.ino) else { return };
        let Ok((parent, name)) = self.resolve_parent(path) else { return };
        if let Ok(Kind::Dir { entries }) = self.get_mut(parent).map(|i| &mut i.kind) {
            entries.remove(name);
        }
        if self.get(ino).is_ok_and(Inode::is_dir) {
            self.remove_subtree(ino);
        } else {
            let _ = self.unlink_ino(ino);
        }
    }

    /// Sort chunks by the order in which files use them.
    pub fn chunk_order(&self, chunks: &BTreeSet<Hash>) -> Vec<Hash> {
        let mut left = chunks.clone();
        let files = self.nodes().into_values().filter_map(|n| match n {
            Node::File { chunks, .. } => Some(chunks),
            _ => None,
        });
        files.flatten().filter(|h| left.remove(h)).collect()
    }

    /// The contents of a chunk, if loaded.
    pub fn chunk(&self, h: &Hash) -> Option<&[u8]> {
        self.store.get(h)
    }

    /// Chunks that writing `len` bytes at `offset`, or changing the size, needs
    /// loaded first.
    pub fn missing_for_change(&self, ino: Ino, offset: u64, len: u64, new_size: Option<u64>) -> Vec<Hash> {
        const C: u64 = CHUNK_SIZE as u64;
        let Ok(Kind::File { chunks, size }) = self.get(ino).map(|i| &i.kind) else { return Vec::new() };
        let new = new_size.unwrap_or((offset + len).max(*size));
        let first = offset.min(*size).min(new) / C;
        let last = if new == *size { offset + len } else { new }.div_ceil(C);
        let range = chunks.iter().skip(first as usize).take(last.saturating_sub(first) as usize);
        range.filter(|h| self.store.get(h).is_none()).copied().collect()
    }

    /// Chunks that reading `len` bytes at `offset` needs loaded first.
    pub fn missing_for_read(&self, ino: Ino, offset: u64, len: u64) -> Vec<Hash> {
        const C: u64 = CHUNK_SIZE as u64;
        let Ok(Kind::File { chunks, size }) = self.get(ino).map(|i| &i.kind) else { return Vec::new() };
        let end = offset.saturating_add(len).min(*size).div_ceil(C);
        let range = chunks.iter().skip((offset / C) as usize).take(end.saturating_sub(offset / C) as usize);
        range.filter(|h| self.store.get(h).is_none()).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(v: &mut MemVfs, path: &str, data: &[u8]) -> Ino {
        let ino = v.open(path, OpenOptions { create: true, truncate: true, ..Default::default() }).unwrap();
        v.write_at(ino, 0, data).unwrap();
        v.close(ino).unwrap();
        ino
    }
    fn read(v: &MemVfs, path: &str) -> Vec<u8> {
        let m = v.stat(path).unwrap();
        assert_eq!(v.missing_for_read(m.ino, 0, m.size), Vec::<Hash>::new());
        let mut b = vec![0; m.size as usize];
        v.read_at(m.ino, 0, &mut b).unwrap();
        b
    }

    #[test]
    fn an_image_and_the_changes_on_top_of_it() {
        // Build an image.
        let mut a = MemVfs::new();
        a.mkdir("/bin").unwrap();
        a.mkdir("/etc").unwrap();
        a.mkdir("/tmp").unwrap();
        put(&mut a, "/tmp/scratch", b"never saved");
        let tool = put(&mut a, "/bin/tool", &[7; 100_000]);
        a.set_mode(tool, 0o755).unwrap();
        put(&mut a, "/etc/a", b"a");
        put(&mut a, "/etc/b", b"b");
        a.symlink("tool", "/bin/t").unwrap();
        let (image, chunks) = a.layer(&Base::default());
        assert_eq!(chunks.len(), 4);

        // Start from it without any contents.
        let start = || {
            let mut v = MemVfs::new();
            v.mkdir("/tmp").unwrap();
            v.apply_layer(&image).unwrap();
            let base = v.base();
            (v, base)
        };
        let (mut b, base) = start();
        assert_eq!(b.layer(&base).0, MAGIC, "nothing changed yet");
        let m = b.stat("/bin/t").unwrap();
        assert_eq!((m.size, m.mode), (100_000, 0o755));
        assert_eq!(b.missing_for_read(m.ino, 0, 10).len(), 1);
        assert_eq!(b.missing_for_change(m.ino, 65_536, 1, None).len(), 1);
        assert_eq!(b.missing_for_change(m.ino, 0, 0, Some(0)).len(), 0);
        for h in &chunks {
            b.load_chunk(a.chunk(h).unwrap().to_vec());
        }

        // Change things, save, and load that on a new start.
        b.unlink("/etc/a").unwrap();
        b.mkdir("/work").unwrap();
        put(&mut b, "/work/x", b"new");
        b.link("/work/x", "/work/y").unwrap();
        put(&mut b, "/etc/b", b"changed");
        b.unlink("/bin/t").unwrap();
        b.mkdir("/bin/t").unwrap();
        put(&mut b, "/bin/t/inside", b"");
        let (saved, own) = b.layer(&base);
        assert_eq!(own.len(), 2, "image contents are not saved again");
        let (mut c, base) = start();
        c.apply_layer(&saved).unwrap();
        for h in &own {
            c.load_chunk(b.chunk(h).unwrap().to_vec());
        }
        assert_eq!(c.stat("/etc/a"), Err(Errno::Noent));
        assert_eq!(read(&c, "/etc/b"), b"changed");
        assert_eq!(read(&c, "/work/y"), b"new");
        assert_eq!(c.stat("/work/y").unwrap().nlink, 2);
        assert_eq!(c.stat("/bin/t/inside").unwrap().size, 0);
        assert_eq!(c.layer(&base).0, saved, "saving again gives the same bytes");
    }

    #[test]
    fn damaged_layers_are_refused() {
        let mut a = MemVfs::new();
        a.mkdir("/d").unwrap();
        put(&mut a, "/d/f", b"data");
        a.symlink("/d", "/l").unwrap();
        let (good, _) = a.layer(&Base::default());
        for cut in 5..good.len() {
            let _ = MemVfs::new().apply_layer(&good[..cut]); // must not panic
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0xff;
            let _ = MemVfs::new().apply_layer(&bad);
        }
        assert!(MemVfs::new().apply_layer(b"WOL1\x00\x04\x00\x00\x00/../\x00\x00\x00\x00").is_err());
    }
}
