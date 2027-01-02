//! One directory entry per path. Fixture helpers create ancestors, runtime
//! writes require existing parents. The simulated installer runs as 1000:1000.
use super::{MockEnv, Operation};
use crate::root_protocol::{Action, Request};
use crate::traits::*;
use std::{
    collections::HashMap,
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf},
};
const USER: u32 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Text(String),
    Binary(Vec<u8>),
    Directory,
    Symlink(PathBuf),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: Kind,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub nlink: u64,
    pub modified: std::time::SystemTime,
}
impl Node {
    fn new(kind: Kind, uid: u32, mode: u32) -> Self {
        Self {
            kind,
            uid,
            gid: uid,
            nlink: 1,
            modified: std::time::SystemTime::now(),
            mode,
        }
    }
    fn file(&self) -> bool {
        matches!(self.kind, Kind::Text(_) | Kind::Binary(_))
    }
    fn bytes(&self) -> Result<&[u8]> {
        match &self.kind {
            Kind::Text(s) => Ok(s.as_bytes()),
            Kind::Binary(b) => Ok(b),
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }
    fn permissions(&self) -> u32 {
        let shift = if self.uid == USER {
            6
        } else if self.gid == USER {
            3
        } else {
            0
        };
        (self.mode >> shift) & 7
    }
    fn readable(&self) -> bool {
        self.permissions() & 4 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSystem {
    pub nodes: HashMap<PathBuf, Node>,
}
impl Default for FileSystem {
    fn default() -> Self {
        let mut fs = Self {
            nodes: HashMap::new(),
        };
        for dir in [
            "/etc",
            "/etc/kernel",
            "/etc/modprobe.d",
            "/etc/udev/rules.d",
            "/usr/local/bin",
            "/etc/greetd",
            "/etc/systemd",
            "/etc/pacman.d/hooks",
            "/run",
            "/etc/geoclue",
            "/etc/UPower",
        ] {
            fs.mkdir(Path::new(dir), 0, 0o755).unwrap();
        }
        // The sticky bit protects existing entries here, but the directory
        // is still unsuitable as a parent for general root publication.
        for dir in ["/tmp", "/var/tmp"] {
            let path = Path::new(dir);
            fs.mkdir(path, 0, 0o755).unwrap();
            fs.nodes.get_mut(path).unwrap().mode = 0o1777;
        }
        fs
    }
}

fn owner(path: &Path) -> u32 {
    if ["/etc", "/usr", "/boot", "/sys", "/proc", "/run", "/"]
        .iter()
        .any(|p| path == Path::new(p) || (*p != "/" && path.starts_with(p)))
    {
        0
    } else {
        USER
    }
}
impl FileSystem {
    pub(super) fn migration(&self, file: MigrationFile) -> Result<Option<String>> {
        let path = Path::new(file.path());
        match self.parents(path, false) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            result => result?,
        }
        let Some(node) = self.nodes.get(path) else {
            return Ok(None);
        };
        if !node.file() || node.nlink != 1 {
            return Err(ErrorKind::InvalidInput.into());
        }
        if node.uid != 0 || node.mode & 0o7022 != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let bytes = node.bytes()?;
        if bytes.len() > file.limit() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(
            std::str::from_utf8(bytes)
                .map_err(|_| ErrorKind::InvalidData)?
                .into(),
        ))
    }

    fn mkdir(&mut self, path: &Path, uid: u32, mode: u32) -> Result<()> {
        let parents: Vec<_> = path
            .ancestors()
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        for dir in parents.into_iter().rev() {
            let node = self
                .nodes
                .entry(dir.into())
                .or_insert_with(|| Node::new(Kind::Directory, uid, mode));
            if !matches!(node.kind, Kind::Directory) {
                return Err(ErrorKind::NotADirectory.into());
            }
        }
        Ok(())
    }
    fn seed(&mut self, path: String, kind: Kind, mode: u32) {
        let path = PathBuf::from(path);
        let uid = owner(&path);
        if let Some(parent) = path.parent() {
            self.mkdir(parent, uid, 0o755).unwrap();
        }
        self.nodes.insert(path, Node::new(kind, uid, mode));
    }
    pub fn dir(&mut self, path: String) {
        self.seed(path, Kind::Directory, 0o755)
    }
    pub fn link(&mut self, path: String, target: String) {
        self.seed(path, Kind::Symlink(target.into()), 0o777)
    }
    pub(super) fn reserve_image_backup(&mut self, name: &str) -> String {
        let base = crate::kernel::boot_paths::BACKUP_DIR;
        self.mkdir(Path::new("/var/lib"), 0, 0o755).unwrap();
        self.mkdir(Path::new(base), 0, 0o700).unwrap();
        for suffix in 1_234_567_890_u64.. {
            let path = format!("{base}/genoa-{name}.{suffix:032}");
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.nodes.entry(PathBuf::from(&path))
            {
                entry.insert(Node::new(Kind::Text(String::new()), 0, 0o600));
                return path;
            }
        }
        unreachable!()
    }
    pub fn private_text(&mut self, path: &str, value: &str) {
        self.seed(path.into(), Kind::Text(value.into()), 0o600);
    }
    pub fn insert(&mut self, path: String, value: String) {
        let mode = if owner(Path::new(&path)) == 0 {
            0o644
        } else {
            0o600
        };
        self.seed(path, Kind::Text(value), mode)
    }
    pub fn binary(&mut self, path: String, value: Vec<u8>) {
        self.seed(path, Kind::Binary(value), 0o644)
    }
    pub fn remove(&mut self, path: &str) {
        self.nodes.remove(Path::new(path));
    }
    pub fn contains_key(&self, path: &str) -> bool {
        self.nodes.contains_key(Path::new(path))
    }
    pub fn get(&self, path: &str) -> Option<&String> {
        match &self.nodes.get(Path::new(path))?.kind {
            Kind::Text(s) => Some(s),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, path: &str) -> Option<&mut String> {
        match &mut self.nodes.get_mut(Path::new(path))?.kind {
            Kind::Text(s) => Some(s),
            _ => None,
        }
    }
    // Dotfiles are frequently reached through a linked parent directory.
    fn resolve_link(&self, path: &Path) -> Result<PathBuf> {
        let mut current = path.to_owned();
        for _ in 0..40 {
            let mut resolved = PathBuf::new();
            let mut components = current.components();
            let mut followed = false;
            while let Some(part) = components.next() {
                if part == std::path::Component::ParentDir {
                    resolved.pop();
                    continue;
                }
                resolved.push(part);
                if let Some(Node {
                    kind: Kind::Symlink(target),
                    ..
                }) = self.nodes.get(&resolved)
                {
                    resolved.pop();
                    resolved.push(target);
                    resolved.extend(components);
                    followed = true;
                    break;
                }
            }
            if !followed {
                return Ok(resolved);
            }
            current = resolved;
        }
        Err(Error::other("Too many symlinks"))
    }
    fn resolve_entry(&self, path: &Path) -> Result<PathBuf> {
        let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
        Ok(self.resolve_link(parent)?.join(user_file_name(path)?))
    }
    fn lookup(&self, path: &Path) -> Result<&Node> {
        self.nodes
            .get(&self.resolve_link(path)?)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }
    fn parents(&self, path: &Path, creating: bool) -> Result<()> {
        root_path(path)?;
        for p in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            match self.nodes.get(p) {
                Some(n) if n.kind == Kind::Directory && n.uid == 0 && n.mode & 0o022 == 0 => {}
                Some(_) => return Err(ErrorKind::PermissionDenied.into()),
                None if creating => {}
                None => {
                    return Err(Error::new(
                        ErrorKind::NotFound,
                        format!("Missing parent {}", p.display()),
                    ));
                }
            }
        }
        Ok(())
    }
    fn private(&mut self, path: &Path) -> Result<()> {
        let n = self.nodes.get_mut(path).ok_or(ErrorKind::NotFound)?;
        if n.kind != Kind::Directory || n.uid != USER {
            return Err(ErrorKind::PermissionDenied.into());
        }
        n.mode = 0o700;
        Ok(())
    }
}
impl std::ops::Index<&str> for FileSystem {
    type Output = String;
    fn index(&self, path: &str) -> &String {
        self.get(path)
            .unwrap_or_else(|| panic!("No text fixture at {path}"))
    }
}

impl SystemProbe for MockEnv {
    fn current_dir(&self) -> Result<PathBuf> {
        self.cwd.clone().ok_or_else(|| ErrorKind::NotFound.into())
    }
    fn read_link(&self, path: &Path) -> Result<PathBuf> {
        match &self
            .fs
            .borrow()
            .nodes
            .get(path)
            .ok_or(ErrorKind::NotFound)?
            .kind
        {
            Kind::Symlink(target) => Ok(target.clone()),
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }
    fn list_paths(&self, path: &Path) -> Result<Vec<PathBuf>> {
        if !self.directory_present(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(self
            .fs
            .borrow()
            .nodes
            .keys()
            .filter(|p| p.parent() == Some(path))
            .cloned()
            .collect())
    }

    fn command_exists(&self, cmd: &str) -> bool {
        self.available_commands.contains(cmd)
    }
    fn get_env_var(&self, key: &str) -> Option<String> {
        self.env_vars.get(key).cloned()
    }
    fn path_exists(&self, path: &Path) -> bool {
        self.fs.borrow().lookup(path).is_ok()
    }
    fn path_is_dir(&self, path: &Path) -> bool {
        self.fs
            .borrow()
            .lookup(path)
            .is_ok_and(|n| n.kind == Kind::Directory)
    }
    fn is_symlink(&self, path: &Path) -> bool {
        self.fs
            .borrow()
            .nodes
            .get(path)
            .is_some_and(|n| matches!(n.kind, Kind::Symlink(_)))
    }
    fn is_regular_file(&self, path: &Path) -> Result<bool> {
        let fs = self.fs.borrow();
        if path.file_name().is_none() {
            return Ok(false);
        }
        Ok(fs
            .nodes
            .get(&fs.resolve_entry(path)?)
            .is_some_and(Node::file))
    }
    fn read_file_to_string(&self, path: &Path) -> Result<String> {
        String::from_utf8(self.read_file_bytes(path)?)
            .map_err(|e| Error::new(ErrorKind::InvalidData, e))
    }
    fn read_file_bytes(&self, path: &Path) -> Result<Vec<u8>> {
        let fs = self.fs.borrow();
        if self.unreadable_files.contains(super::key(path)?) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let resolved = fs.resolve_link(path)?;
        if resolved
            .ancestors()
            .skip(1)
            .any(|dir| fs.nodes.get(dir).is_some_and(|n| n.permissions() & 1 == 0))
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let node = fs.nodes.get(&resolved).ok_or(ErrorKind::NotFound)?;
        if !node.readable() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(node.bytes()?.to_vec())
    }
    fn read_small_file(&self, path: &Path, max: usize) -> Result<String> {
        let text = self.read_file_to_string(path)?;
        if text.len() > max {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(text)
    }
    fn directory_present(&self, path: &Path) -> Result<bool> {
        if self.unreadable_files.contains(super::key(path)?) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if self.path_is_dir(path) {
            Ok(true)
        } else if self.path_exists(path) {
            Err(ErrorKind::NotADirectory.into())
        } else {
            Ok(false)
        }
    }
    fn list_dir_file_names(&self, path: &Path) -> Result<Vec<String>> {
        if !self.directory_present(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        let mut names = self
            .fs
            .borrow()
            .nodes
            .keys()
            .filter(|p| p.parent() == Some(path))
            .map(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .map(String::from)
                    .ok_or_else(|| Error::from(ErrorKind::InvalidData))
            })
            .collect::<Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    }
}

impl UserConfig for MockEnv {
    fn remove_user_file(&self, path: &Path) -> Result<()> {
        let mut fs = self.fs.borrow_mut();
        if fs.nodes.get(path).ok_or(ErrorKind::NotFound)?.kind == Kind::Directory {
            return Err(ErrorKind::IsADirectory.into());
        }
        fs.nodes.remove(path);
        Ok(())
    }
    fn create_user_link(&self, target: &Path, dest: &Path) -> Result<()> {
        let mut fs = self.fs.borrow_mut();
        if fs
            .lookup(dest.parent().ok_or(ErrorKind::InvalidInput)?)?
            .kind
            != Kind::Directory
        {
            return Err(ErrorKind::NotADirectory.into());
        }
        if fs.nodes.contains_key(dest) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        fs.nodes.insert(
            dest.into(),
            Node::new(Kind::Symlink(target.into()), USER, 0o777),
        );
        Ok(())
    }
    fn backup_if_present(&self, dest: &Path) -> Result<Option<PathBuf>> {
        if !self.fs.borrow().nodes.contains_key(dest) {
            return Ok(None);
        }
        let parent = dest.parent().ok_or(ErrorKind::InvalidInput)?;
        let name = dest.file_name().ok_or(ErrorKind::InvalidInput)?;
        let mut i = 0;
        let dir = loop {
            let dir = parent.join(format!(".genoa-backup-{i}"));
            if !self.fs.borrow().nodes.contains_key(&dir) {
                break dir;
            }
            i += 1;
        };
        self.ensure_private_dir(&dir)?;
        let backup = dir.join(name);
        self.rename_path(dest, &backup)?;
        Ok(Some(backup))
    }
    fn copy_user_file(&self, src: &Path, dest: &Path, policy: CopyPolicy) -> Result<bool> {
        let fs = self.fs.borrow();
        let input = fs
            .nodes
            .get(&fs.resolve_entry(src)?)
            .ok_or(ErrorKind::NotFound)?;
        if matches!(input.kind, Kind::Symlink(_)) {
            return Err(ErrorKind::InvalidInput.into());
        }
        if !input.file() || (policy == CopyPolicy::NewerExecutable && input.mode & 0o111 == 0) {
            return Ok(false);
        }
        if !input.readable() || self.unreadable_files.contains(super::key(src)?) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let policy = Publication::Copy {
            policy,
            mode: input.mode,
            modified: input.modified,
        };
        let kind = input.kind.clone();
        drop(fs);
        Ok(self.publish_kind(dest, kind, policy)?)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.fs.borrow_mut().mkdir(path, USER, 0o755)
    }
    fn create_private_dir_all(&self, path: &Path) -> Result<()> {
        self.fs.borrow_mut().mkdir(path, USER, 0o700)
    }
    fn ensure_private_dir(&self, path: &Path) -> Result<()> {
        self.create_private_dir_all(path)?;
        self.fs.borrow_mut().private(path)
    }
    fn private_file_needs_repair(&self, path: &Path) -> Result<bool> {
        let fs = self.fs.borrow();
        let node = fs.nodes.get(path).ok_or(ErrorKind::NotFound)?;
        if !node.file() || node.uid != USER {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(node.mode & 0o077 != 0)
    }
    fn publish_user_file(&self, path: &Path, content: &str) -> PublishResult {
        self.publish_user(path, content, Publication::Managed)
    }
    fn create_user_file(&self, path: &Path, content: &str) -> PublishResult {
        self.publish_user(path, content, Publication::CreateOnly)
    }
    fn write_private_string_to_file(&self, path: &Path, content: &str) -> PublishResult {
        self.publish_user(path, content, Publication::Private)
    }
    fn edit_user_file_in_place(&self, path: &Path, content: &str) -> Result<()> {
        let mut fs = self.fs.borrow_mut();
        let target = fs.resolve_link(path)?;
        let node = fs.nodes.get_mut(&target).ok_or(ErrorKind::NotFound)?;
        if !node.file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        if node.permissions() & 2 == 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.record(Operation::EditUserFile(path.into()))?;
        node.kind = Kind::Text(content.into());
        node.modified = std::time::SystemTime::now();
        Ok(())
    }
    fn remove_dir_all(&self, path: &Path) -> Result<()> {
        if !self.is_symlink(path) && !self.directory_present(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        self.fs
            .borrow_mut()
            .nodes
            .retain(|key, _| !key.starts_with(path));
        Ok(())
    }
    fn rename_path(&self, from: &Path, to: &Path) -> Result<()> {
        let mut fs = self.fs.borrow_mut();
        let node = fs.nodes.get(from).ok_or(ErrorKind::NotFound)?;
        if from == to {
            return Ok(());
        }
        if to.starts_with(from) {
            return Err(ErrorKind::InvalidInput.into());
        }
        if fs.lookup(to.parent().ok_or(ErrorKind::InvalidInput)?)?.kind != Kind::Directory {
            return Err(ErrorKind::NotADirectory.into());
        }
        if let Some(dst) = fs.nodes.get(to)
            && ((dst.kind == Kind::Directory) != (node.kind == Kind::Directory)
                || fs.nodes.keys().any(|k| k.parent() == Some(to)))
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let moves: Vec<_> = fs
            .nodes
            .keys()
            .filter(|p| p.starts_with(from))
            .cloned()
            .collect();
        for path in moves {
            let suffix = path.strip_prefix(from).unwrap();
            let dest = if suffix.as_os_str().is_empty() {
                to.into()
            } else {
                to.join(suffix)
            };
            let value = fs.nodes.remove(&path).unwrap();
            fs.nodes.insert(dest, value);
        }
        Ok(())
    }
}

impl MockEnv {
    fn publish_user(&self, path: &Path, content: &str, policy: Publication) -> PublishResult {
        self.publish_kind(path, Kind::Text(content.into()), policy)
            .map(drop)
    }
    fn publish_kind(
        &self,
        path: &Path,
        kind: Kind,
        policy: Publication,
    ) -> std::result::Result<bool, PublishError> {
        let Some(parent) = self
            .commit_user_file(path, kind, policy)
            .map_err(PublishError::BeforeCommit)?
        else {
            return Ok(false);
        };
        self.record(Operation::SyncUserDirectory(parent))
            .map_err(PublishError::CommittedButNotDurable)?;
        Ok(true)
    }

    fn commit_user_file(
        &self,
        path: &Path,
        kind: Kind,
        policy: Publication,
    ) -> Result<Option<PathBuf>> {
        let mut fs = self.fs.borrow_mut();
        let dest = fs.resolve_entry(path)?;
        let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
        if policy == Publication::Private {
            fs.private(parent)?;
        }
        let dir = fs.lookup(parent)?;
        if dir.kind != Kind::Directory {
            return Err(ErrorKind::NotADirectory.into());
        }
        if dir.permissions() != 7 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let gid = if dir.mode & 0o2000 != 0 {
            dir.gid
        } else {
            USER
        };
        let mut mode = if policy == Publication::Private {
            0o600
        } else {
            0o644
        };
        if let Some(old) = fs.nodes.get(&dest) {
            if policy.missing_only() {
                return Ok(None);
            }
            if policy == Publication::CreateOnly {
                return Err(ErrorKind::AlreadyExists.into());
            }
            if !old.file() || old.nlink != 1 || old.mode & 0o7000 != 0 {
                return Err(ErrorKind::InvalidInput.into());
            }
            if old.uid != USER || old.permissions() & 2 == 0 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            if let Publication::Copy { modified, .. } = policy
                && old.modified >= modified
            {
                return Ok(None);
            }
            if policy == Publication::Managed {
                if gid != old.gid {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                mode = old.mode;
            }
        }
        self.record(Operation::PublishUserFile(path.into()))?;
        let mut node = Node::new(kind, USER, policy.copy_mode().unwrap_or(mode));
        node.gid = gid;
        fs.nodes.insert(dest, node);
        Ok(Some(parent.into()))
    }
    fn publish(&self, dest: &Path, kind: Kind, action: Action) -> Result<bool> {
        let mut fs = self.fs.borrow_mut();
        Request::new(
            action,
            dest,
            match &kind {
                Kind::Binary(b) => b.len(),
                Kind::Text(s) => s.len(),
                _ => return Err(ErrorKind::InvalidInput.into()),
            } as u64,
        )?;
        fs.parents(dest, false)?;
        let mode = match action {
            Action::Publish(mode) => mode,
            Action::Tlp => 0o644,
            _ => return Err(ErrorKind::InvalidInput.into()),
        };
        let mut pending = false;
        if action == Action::Tlp
            && let Some(marker) = fs.nodes.get(Path::new(TLP_PENDING))
        {
            if !marker.file() || marker.nlink != 1 {
                return Err(ErrorKind::InvalidInput.into());
            }
            if marker.uid != 0
                || marker.gid != 0
                || marker.mode != 0o600
                || !marker.bytes()?.is_empty()
            {
                return Err(ErrorKind::InvalidData.into());
            }
            pending = true;
        }
        let wanted = Node::new(kind, 0, mode);
        if let Some(node) = fs.nodes.get(dest) {
            let legacy = action == Action::Tlp && matches!(node.kind, Kind::Symlink(_));
            if !(legacy || node.file()) || node.nlink != 1 {
                return Err(ErrorKind::InvalidInput.into());
            }
            if !legacy
                && node.uid == 0
                && node.gid == 0
                && node.mode == mode
                && node.bytes()? == wanted.bytes()?
            {
                return Ok(pending);
            }
        }
        self.record(Operation::publish(dest, mode))?;
        if action == Action::Tlp && !pending {
            fs.private_text(TLP_PENDING, "");
        }
        fs.nodes.insert(dest.into(), wanted);
        if let Some((_, failure)) = self
            .after_publish
            .borrow_mut()
            .take_if(|(path, _)| path == dest)
        {
            return Err(Error::other(failure));
        }
        Ok(true)
    }
}
impl RootFiles for MockEnv {
    fn stage_tlp_config(&self, content: &str) -> Result<bool> {
        self.publish(
            Path::new("/etc/tlp.conf"),
            Kind::Text(content.into()),
            Action::Tlp,
        )
    }

    fn install_string_to_root_file(&self, dest: &Path, content: &str, mode: &str) -> Result<bool> {
        self.publish(
            dest,
            Kind::Text(content.into()),
            Action::Publish(root_mode(mode)?),
        )
    }
    fn install_file_to_root(&self, source: &Path, dest: &Path, mode: &str) -> Result<()> {
        Action::Publish(root_mode(mode)?).authorize(dest)?;
        if self.is_symlink(source) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let kind = match String::from_utf8(self.read_file_bytes(source)?) {
            Ok(s) => Kind::Text(s),
            Err(e) => Kind::Binary(e.into_bytes()),
        };
        self.publish(dest, kind, Action::Publish(root_mode(mode)?))
            .map(drop)
    }
    fn create_root_dir_all(&self, path: &Path) -> Result<()> {
        Action::Ensure.authorize(path)?;
        let mut fs = self.fs.borrow_mut();
        fs.parents(path, true)?;
        if let Some(node) = fs.nodes.get(path) {
            if node.kind != Kind::Directory {
                return Err(ErrorKind::NotADirectory.into());
            }
            if node.uid != 0 || node.mode & 0o022 != 0 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            return Ok(());
        }
        self.record(Operation::CreateRootDirectory(path.into()))?;
        fs.mkdir(path, 0, 0o755)
    }
    fn remove_root_regular_file(&self, path: &Path) -> Result<bool> {
        Action::Remove.authorize(path)?;
        let mut fs = self.fs.borrow_mut();
        match fs.parents(path, false) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            result => result?,
        }
        let Some(node) = fs.nodes.get(path) else {
            return Ok(false);
        };
        if !node.file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        self.record(Operation::RemoveRootFile(path.into()))?;
        fs.nodes.remove(path);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn privileged_comparison_can_search_a_restricted_directory() {
        let env = MockEnv::default();
        let path = Path::new("/etc/genoa/kernel-policy");
        env.create_root_dir_all(path.parent().unwrap()).unwrap();
        for mode in [0o700, 0o750] {
            env.fs
                .borrow_mut()
                .nodes
                .get_mut(path.parent().unwrap())
                .unwrap()
                .mode = mode;
            assert_eq!(
                env.install_string_to_root_file(path, "lts", "644").unwrap(),
                mode == 0o700
            );
            assert_eq!(
                env.read_file_bytes(path).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn protected_files_need_trusted_parents_and_obey_read_permissions() {
        let env = MockEnv::default();
        let path = Path::new("/etc/genoa/migrations/kernel-cmdline.pre-systemd-initramfs-v1");
        assert!(
            env.install_string_to_root_file(path, "secret", "600")
                .is_err()
        );
        env.create_root_dir_all(path.parent().unwrap()).unwrap();
        env.install_string_to_root_file(path, "secret", "600")
            .unwrap();
        assert!(
            !env.install_string_to_root_file(path, "secret", "600")
                .unwrap()
        );
        assert_eq!(
            env.read_file_bytes(path).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        env.fs
            .borrow_mut()
            .nodes
            .get_mut(path.parent().unwrap())
            .unwrap()
            .mode = 0o777;

        assert!(
            env.install_string_to_root_file(path, "other", "600")
                .is_err()
        );
        assert_eq!(
            env.fs.borrow()["/etc/genoa/migrations/kernel-cmdline.pre-systemd-initramfs-v1"],
            "secret"
        );
    }
}
