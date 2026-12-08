//! `config.json5`: every setting, in sections.
//!
//! What's wrong in it never stops Ina: a bad value's default is used, a file that doesn't parse
//! leaves every default. [`File::issues`] and [`File::broken`] say so, for the settings view.

pub mod json5;
pub mod keymap;
pub mod schema;
pub mod view;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use schema::Schema;
use serde_json::Value;

/// Values by "section.key".
pub type Values = BTreeMap<String, Value>;

pub const FILE: &str = "config.json5";

pub struct File {
    pub schema: Schema,
    path: PathBuf,
    /// The file as it is on disk; None when there is none.
    src: Option<String>,
    pub values: Values,
    pub issues: HashMap<String, String>,
    /// Why nothing in the file could be used.
    pub broken: Option<String>,
}

fn split(id: &str) -> (&str, Option<&str>) {
    id.split_once('.').map_or((id, None), |(s, k)| (s, Some(k)))
}

impl File {
    pub fn new(schema: Schema, dir: &Path) -> File {
        let mut f = File { schema, path: dir.join(FILE), src: None, values: Values::new(), issues: HashMap::new(), broken: None };
        f.reload();
        f
    }

    /// Reads the file again; whether it changed.
    pub fn reload(&mut self) -> bool {
        let (src, unreadable) = match std::fs::read(&self.path) {
            Ok(b) => match String::from_utf8(b) {
                Ok(s) => (Some(s), None),
                Err(_) => (None, Some("it isn't UTF-8 text".to_owned())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(e) => (None, Some(e.to_string())),
        };
        let was = (self.src.take(), self.broken.take());
        self.src = src;
        self.values.clear();
        let mut stray = Vec::new();
        self.broken = unreadable.or_else(|| match json5::parse(self.src.as_deref().unwrap_or("")) {
            Ok(None) => None,
            Ok(Some(root)) if !root.value.is_object() => Some("the file must be an object: { … }".into()),
            Ok(Some(root)) => {
                for m in &root.members {
                    let Some(section) = self.schema.sections.iter().find(|s| s.id == m.key) else {
                        stray.push((m.key.clone(), "There is no such section"));
                        continue;
                    };
                    // A section given twice counts as it was given last.
                    self.values.retain(|id, _| split(id).0 != m.key);
                    if !m.node.value.is_object() {
                        stray.push((m.key.clone(), "This section must be { … }. Its defaults are used"));
                    }
                    for o in &m.node.members {
                        let id = format!("{}.{}", m.key, o.key);
                        if !section.options.iter().any(|x| x.id == id) {
                            stray.push((id.clone(), "There is no such option"));
                        }
                        self.values.insert(id, o.node.value.clone());
                    }
                }
                None
            }
            Err(e) => Some(e),
        });
        self.issues = self.schema.check(&self.values);
        self.issues.extend(stray.into_iter().map(|(k, e)| (k, e.to_owned())));
        was != (self.src.clone(), self.broken.clone())
    }

    /// The file's text, or what a new one would hold.
    pub fn text(&self) -> String {
        self.src.clone().unwrap_or_else(|| self.schema.template())
    }

    pub fn save(&mut self, text: &str) -> Result<(), String> {
        // Someone's dotfiles may be behind a link: write through it rather than over it.
        let path = self.path.canonicalize().unwrap_or_else(|_| self.path.clone());
        let tmp = path.with_extension("json5.tmp");
        path.parent().map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&tmp, text))
            .and_then(|()| match std::fs::metadata(&path) {
                Ok(m) => std::fs::set_permissions(&tmp, m.permissions()),
                Err(_) => Ok(()),
            })
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|e| {
                std::fs::remove_file(&tmp).ok();
                format!("{}: {e}", path.display())
            })?;
        self.reload();
        Ok(())
    }

    /// Reads what is there now, so a change made elsewhere a moment ago isn't undone.
    fn fresh(&mut self) -> Result<String, String> {
        self.reload();
        match &self.broken {
            Some(e) => Err(format!("{FILE} can't be changed until it is fixed: {e}")),
            None => Ok(self.text()),
        }
    }

    pub fn set(&mut self, id: &str, value: &Value) -> Result<(), String> {
        let (section, key) = split(id);
        let text = json5::set(&self.fresh()?, section, key.unwrap_or_default(), value)?;
        self.save(&text)
    }

    /// Takes an option out of the file, or a whole section.
    pub fn reset(&mut self, id: &str) -> Result<(), String> {
        let (section, key) = split(id);
        let text = json5::remove(&self.fresh()?, section, key)?;
        self.save(&text)
    }

    pub fn backup(&self) -> PathBuf {
        self.path.with_extension("json5.bak")
    }

    fn keep(&self) -> Result<(), String> {
        if self.path.exists() {
            std::fs::copy(&self.path, self.backup()).map_err(|e| format!("{}: {e}", self.backup().display()))?;
        }
        Ok(())
    }

    /// A section back to its defaults. The file as it was is kept beside it.
    pub fn reset_section(&mut self, section: &str) -> Result<(), String> {
        let text = self.fresh()?;
        self.keep()?;
        let text = json5::replace_section(&text, section, &self.schema.section_template(section))?;
        self.save(&text)
    }

    /// Everything back to its default. The file as it was is kept beside it.
    pub fn reset_all(&mut self) -> Result<(), String> {
        self.keep()?;
        let text = self.schema.template();
        self.save(&text)
    }
}
