//! What a volume should hold, and a driver that does the same to both.

use std::collections::BTreeMap;
use std::rc::Rc;

use marrowfs::{Attributes, BLOCK_SIZE, Error, Kind, Name, NodeId, Options, Volume};

use crate::disk::{Disk, DiskError};

pub type VolumeError = Error<DiskError>;

const BLOCK_BYTES: u64 = BLOCK_SIZE as u64;

/// A file by its blocks. What is missing is a hole.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Contents {
    pub size: u64,
    pub blocks: BTreeMap<u64, Rc<Vec<u8>>>,
}

impl Contents {
    pub fn write(&mut self, offset: u64, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut done = 0;
        while done < data.len() {
            let position = offset + done as u64;
            let start = (position % BLOCK_BYTES) as usize;
            let length = (data.len() - done).min(BLOCK_SIZE - start);
            let block = self.blocks.entry(position / BLOCK_BYTES).or_default();
            let block = Rc::make_mut(block);
            block.resize(BLOCK_SIZE, 0);
            block[start..start + length].copy_from_slice(&data[done..done + length]);
            done += length;
        }
        self.size = self.size.max(offset + data.len() as u64);
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Node {
    Directory,
    File(Contents),
}

/// All files and directories by their paths, such as `/a/b`. The root is the empty path.
#[derive(Clone, PartialEq, Eq)]
pub struct Model(pub BTreeMap<String, Node>);

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap()
}

impl Model {
    pub fn empty() -> Self {
        Self(BTreeMap::from([(String::new(), Node::Directory)]))
    }

    fn is_directory(&self, path: &str) -> Result<(), VolumeError> {
        match self.0.get(path) {
            None => Err(Error::NotFound),
            Some(Node::File(_)) => Err(Error::NotDirectory),
            Some(Node::Directory) => Ok(()),
        }
    }

    fn below<'a>(&'a self, path: &str) -> impl Iterator<Item = &'a String> {
        let prefix = format!("{path}/");
        self.0
            .range(prefix.clone()..)
            .map(|(key, _)| key)
            .take_while(move |key| key.starts_with(&prefix))
    }

    fn file(&mut self, path: &str) -> Result<&mut Contents, VolumeError> {
        match self.0.get_mut(path) {
            None => Err(Error::NotFound),
            Some(Node::Directory) => Err(Error::IsDirectory),
            Some(Node::File(contents)) => Ok(contents),
        }
    }

    fn create(&mut self, path: &str, kind: Kind) -> Result<(), VolumeError> {
        self.is_directory(split(path).0)?;
        if self.0.contains_key(path) {
            return Err(Error::AlreadyExists);
        }
        let node = match kind {
            Kind::File => Node::File(Contents::default()),
            Kind::Directory => Node::Directory,
        };
        self.0.insert(path.to_owned(), node);
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), VolumeError> {
        self.is_directory(split(path).0)?;
        if self.below(path).next().is_some() {
            return Err(Error::DirectoryNotEmpty);
        }
        self.0.remove(path).map(|_| ()).ok_or(Error::NotFound)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), VolumeError> {
        self.is_directory(split(from).0)?;
        let is_file = match self.0.get(from) {
            None => return Err(Error::NotFound),
            Some(node) => *node != Node::Directory,
        };
        self.is_directory(split(to).0)?;
        if from == to {
            return Ok(());
        }
        if !is_file && format!("{}/", split(to).0).starts_with(&format!("{from}/")) {
            return Err(Error::MoveIntoItself);
        }
        match self.0.get(to) {
            Some(Node::File(_)) if is_file => {}
            Some(_) => return Err(Error::AlreadyExists),
            None => {}
        }
        let mut moved: Vec<String> = self.below(from).cloned().collect();
        moved.push(from.to_owned());
        for path in moved {
            let node = self.0.remove(&path).unwrap();
            self.0.insert(format!("{to}{}", &path[from.len()..]), node);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum Operation {
    Create(String, Kind),
    Write(String, u64, Vec<u8>),
    Truncate(String),
    Remove(String),
    Rename(String, String),
    Sync,
}

impl Operation {
    pub fn file(path: &str) -> Self {
        Self::Create(path.to_owned(), Kind::File)
    }

    pub fn directory(path: &str) -> Self {
        Self::Create(path.to_owned(), Kind::Directory)
    }

    pub fn write(path: &str, offset: u64, data: impl Into<Vec<u8>>) -> Self {
        Self::Write(path.to_owned(), offset, data.into())
    }

    pub fn truncate(path: &str) -> Self {
        Self::Truncate(path.to_owned())
    }

    pub fn remove(path: &str) -> Self {
        Self::Remove(path.to_owned())
    }

    pub fn rename(from: &str, to: &str) -> Self {
        Self::Rename(from.to_owned(), to.to_owned())
    }

    pub fn apply_to_model(&self, model: &mut Model) -> Result<(), VolumeError> {
        match self {
            Self::Create(path, kind) => model.create(path, *kind),
            Self::Write(path, offset, data) => {
                model.file(path)?.write(*offset, data);
                Ok(())
            }
            Self::Truncate(path) => {
                *model.file(path)? = Contents::default();
                Ok(())
            }
            Self::Remove(path) => model.remove(path),
            Self::Rename(from, to) => model.rename(from, to),
            Self::Sync => Ok(()),
        }
    }

    pub fn apply_to_volume(&self, volume: &mut Volume<Disk>) -> Result<(), VolumeError> {
        match self {
            Self::Create(path, kind) => {
                let (directory, name) = parent(volume, path)?;
                volume.create(directory, name, *kind, Attributes::DEFAULT).map(|_| ())
            }
            Self::Write(path, offset, data) => {
                let file = resolve(volume, path)?;
                let length = volume.write_at(file, *offset, data)?;
                assert_eq!(length, data.len(), "a short write");
                Ok(())
            }
            Self::Truncate(path) => {
                let file = resolve(volume, path)?;
                volume.truncate(file)
            }
            Self::Remove(path) => {
                let (directory, name) = parent(volume, path)?;
                volume.remove(directory, name)
            }
            Self::Rename(from, to) => {
                let (from, name) = parent(volume, from)?;
                let (to, new_name) = parent(volume, to)?;
                volume.rename(from, name, to, new_name)
            }
            Self::Sync => volume.sync(),
        }
    }
}

pub fn resolve(volume: &mut Volume<Disk>, path: &str) -> Result<NodeId, VolumeError> {
    let mut node = Volume::<Disk>::ROOT;
    for name in path.split('/').skip(1) {
        node = volume.lookup(node, Name::new(name).unwrap())?.node;
    }
    Ok(node)
}

fn parent<'a>(volume: &mut Volume<Disk>, path: &'a str) -> Result<(NodeId, Name<'a>), VolumeError> {
    let (directory, name) = split(path);
    Ok((resolve(volume, directory)?, Name::new(name).unwrap()))
}

pub fn mount(disk: Disk) -> Volume<Disk> {
    let volume = Volume::mount(disk, Options::default()).unwrap();
    assert_eq!(volume.damage(), None);
    volume
}

/// Compares everything that can be seen in the volume with the model.
pub fn compare(volume: &mut Volume<Disk>, model: &Model) -> Result<(), String> {
    let mut paths = Vec::new();
    let mut open = vec![(String::new(), Volume::<Disk>::ROOT)];
    while let Some((path, node)) = open.pop() {
        let status = volume.status(node).map_err(|error| format!("{path}: {error}"))?;
        match (model.0.get(&path), status.kind) {
            (Some(Node::Directory), Kind::Directory) => {
                let mut cursor = 0;
                while let Some((entry, next)) = volume
                    .read_directory(node, cursor)
                    .map_err(|error| format!("{path}: {error}"))?
                {
                    open.push((format!("{path}/{}", entry.name()), entry.node));
                    cursor = next;
                }
            }
            (Some(Node::File(contents)), Kind::File) => {
                compare_file(volume, node, contents).map_err(|error| format!("{path}: {error}"))?;
            }
            (None, _) => return Err(format!("{path} shouldn't exist")),
            _ => return Err(format!("{path} has the wrong kind")),
        }
        paths.push(path);
    }
    if paths.len() == model.0.len() {
        return Ok(());
    }
    let missing: Vec<&String> = model.0.keys().filter(|path| !paths.contains(path)).collect();
    Err(format!("missing: {missing:?}"))
}

fn compare_file(
    volume: &mut Volume<Disk>,
    node: NodeId,
    contents: &Contents,
) -> Result<(), String> {
    /// Larger files have holes, and only the blocks beside the data are read.
    const READ_WHOLE: u64 = 2 * 1024 * 1024;
    let size = volume.status(node).map_err(|error| error.to_string())?.size;
    if size != contents.size {
        return Err(format!("{size} bytes instead of {}", contents.size));
    }
    let blocks = size.div_ceil(BLOCK_BYTES);
    let indexes: Vec<u64> = if size <= READ_WHOLE {
        (0..blocks).collect()
    } else {
        let near = |&index: &u64| [index.saturating_sub(1), index, index + 1];
        let mut indexes: Vec<u64> = contents.blocks.keys().flat_map(near).collect();
        indexes.extend([0, blocks / 2]);
        indexes.sort_unstable();
        indexes.dedup();
        indexes
    };
    let zeros = vec![0; BLOCK_SIZE];
    let mut buffer = vec![0x5a; BLOCK_SIZE];
    for index in indexes {
        let length = volume
            .read_at(node, index * BLOCK_BYTES, &mut buffer)
            .map_err(|error| error.to_string())?;
        let expected_length = size.saturating_sub(index * BLOCK_BYTES).min(BLOCK_BYTES);
        let expected = contents.blocks.get(&index).map_or(&zeros, |block| block);
        if length as u64 != expected_length || buffer[..length] != expected[..length] {
            return Err(format!("block {index} differs"));
        }
    }
    Ok(())
}

/// A volume and the model of what it holds.
pub struct Pair {
    pub volume: Volume<Disk>,
    pub model: Model,
}

impl Pair {
    pub fn new(blocks: usize) -> Self {
        Self { volume: mount(Disk::formatted(blocks)), model: Model::empty() }
    }

    /// Applies an operation to both and expects the same result.
    pub fn run(&mut self, operation: Operation) {
        let expected = operation.apply_to_model(&mut self.model);
        let result = operation.apply_to_volume(&mut self.volume);
        assert_eq!(result, expected, "{operation:.200?}");
    }

    pub fn compare(&mut self) {
        compare(&mut self.volume, &self.model).unwrap();
    }

    /// Commits, compares the volume with the model, mounts it again and does the same.
    pub fn sync_and_remount(self) -> Self {
        let Self { mut volume, model } = self;
        volume.sync().unwrap();
        assert!(!volume.has_changes());
        compare(&mut volume, &model).unwrap();
        let free_blocks = volume.free_blocks();
        let mut volume = mount(volume.into_device());
        assert_eq!(volume.free_blocks(), free_blocks);
        volume.check().unwrap();
        compare(&mut volume, &model).unwrap();
        Self { volume, model }
    }
}
