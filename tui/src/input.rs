use crossterm::event::{KeyCode as K, KeyEvent, KeyModifiers as Mods};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Field {
    File,
    Folder,
    Code,
    Server,
}

pub struct Editor {
    pub field: Field,
    pub text: String,
    pub cursor: usize,
    pub selected: bool,
}

impl Editor {
    pub fn new(field: Field, text: String) -> Self {
        Self {
            field,
            selected: !text.is_empty() && matches!(field, Field::Folder | Field::Server),
            cursor: text.len(),
            text,
        }
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if s.is_empty() {
            return;
        }
        if self.selected {
            self.clear();
        }
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    fn clear(&mut self) {
        self.selected = false;
        self.cursor = 0;
        self.text.clear();
    }

    pub fn key(&mut self, key: KeyEvent) {
        if self.selected && matches!(key.code, K::Delete | K::Backspace) {
            self.clear();
            return;
        }
        if matches!(key.code, K::Right | K::Left | K::Home | K::End) {
            self.selected = false;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match key.code {
            K::Home => self.cursor = 0,
            K::End => self.cursor = self.text.len(),
            K::Left => self.cursor = prev,
            K::Right => self.cursor = next,
            K::Backspace => {
                self.text.drain(prev..self.cursor);
                self.cursor = prev;
            }
            K::Delete => {
                self.text.drain(self.cursor..next);
            }
            K::Char('u') if key.modifiers.contains(Mods::CONTROL) => self.clear(),
            K::Char('a') if key.modifiers.contains(Mods::CONTROL) => self.selected = true,
            K::Char(c) if !key.modifiers.intersects(Mods::CONTROL | Mods::ALT) => {
                self.insert(&c.to_string())
            }
            _ => {}
        }
    }
}

pub struct Entry {
    pub path: PathBuf,
    pub dir: bool,
    pub name: String,
}
pub struct Browser {
    pub folder: PathBuf,
    entries: Vec<Entry>,
    pub filter: Option<String>,
    pub visible: Vec<usize>,
    pub index: usize,
    pub picking_folder: bool,
}

impl Browser {
    pub fn open(path: &Path, picking_folder: bool) -> Result<Self, String> {
        let mut entries = Vec::new();
        let files = path
            .read_dir()
            .map_err(|e| format!("无法浏览 {}（{e}）", path.display()))?;
        for file in files.flatten() {
            let path = file.path();
            let dir = path.is_dir();
            if dir || (!picking_folder && path.is_file()) {
                entries.push(Entry {
                    path,
                    dir,
                    name: file.file_name().to_string_lossy().into_owned(),
                });
            }
        }
        entries.sort_by_cached_key(|entry| (!entry.dir, entry.name.to_lowercase()));
        if let Some(parent) = path.parent() {
            entries.insert(
                0,
                Entry {
                    path: parent.to_owned(),
                    dir: true,
                    name: "..".into(),
                },
            );
        }
        let index = usize::from(path.parent().is_some() && entries.len() > 1);
        Ok(Self {
            folder: path.to_owned(),
            visible: (0..entries.len()).collect(),
            entries,
            filter: None,
            index,
            picking_folder,
        })
    }

    pub fn entry(&self, index: usize) -> Option<&Entry> {
        self.visible.get(index).map(|&i| &self.entries[i])
    }

    pub fn search(&mut self, query: Option<String>) {
        let needle = query.as_deref().unwrap_or_default().to_lowercase();
        self.filter = query;
        self.visible = (0..self.entries.len())
            .filter(|&i| needle.is_empty() || self.entries[i].name.to_lowercase().contains(&needle))
            .collect();
        self.index = usize::from(
            needle.is_empty() && self.folder.parent().is_some() && self.visible.len() > 1,
        );
    }

    pub fn navigate(&mut self, path: &Path) -> Result<(), String> {
        let mut next = Self::open(path, self.picking_folder)?;
        if let Some(i) = next.entries.iter().position(|e| e.path == self.folder) {
            next.index = i;
        }
        *self = next;
        Ok(())
    }
}

pub fn scroll(index: &mut usize, len: usize, key: K) -> bool {
    let last = len.saturating_sub(1);
    *index = match key {
        K::Up | K::Char('k') => index.saturating_sub(1),
        K::Down | K::Char('j') => (*index + 1).min(last),
        K::PageDown => (*index + 10).min(last),
        K::PageUp => index.saturating_sub(10),
        K::Home => 0,
        K::End => last,
        _ => return false,
    };
    true
}
