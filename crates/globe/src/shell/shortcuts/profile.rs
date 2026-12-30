use super::{
    chord,
    keymap::{Assignment, Overrides},
    script_id, table,
};
use crate::saved_file;
use gpui::KeyBindingContextPredicate;
use rustix::fs::{Mode, OFlags};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const MAX_BYTES: usize = 128 * 1024;

#[derive(Clone, Default)]
pub(super) struct Profile {
    // Preserve rules from other operating systems and newer builds on edit.
    rules: Vec<Value>,
}

#[derive(Default)]
pub(super) struct Resolved {
    pub bindings: Overrides,
    pub ignored: usize,
}

pub(super) enum Edit {
    Set(String),
    Unassign,
    Reset,
}

impl Profile {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match rustix::fs::open(path, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            rules: serde_json::from_slice(&bytes)?,
        })
    }

    pub(super) fn write(&self, path: &Path) -> io::Result<()> {
        let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let bytes = serde_json::to_vec_pretty(&self.rules)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        saved_file::prepare(directory, |file| file.write_all(&bytes))?.persist(path)?;
        Ok(())
    }

    pub(super) fn script_ids(&self) -> impl Iterator<Item = &str> {
        self.rules
            .iter()
            .filter_map(|rule| script_id::parse(rule.get("command")?.as_str()?))
    }

    pub(super) fn when(&self, order: usize) -> Option<&str> {
        self.rules.get(order)?.get("when")?.as_str()
    }

    pub(super) fn edit(&mut self, command: &str, edit: Edit, order: Option<usize>) {
        let script = script_id::parse(command).is_some();
        let same = |rule: &Value| rule.get("command").and_then(Value::as_str) == Some(command);
        let previous = if script {
            order.and_then(|i| self.rules.get(i)).filter(|r| same(r))
        } else {
            self.rules.iter().rev().find(|r| same(r))
        }
        .cloned();
        let scoped = script && !matches!(edit, Edit::Reset);
        self.rules.retain(|rule| {
            !same(rule)
                || (scoped
                    && previous
                        .as_ref()
                        .is_none_or(|old| rule.get("when") != old.get("when")))
        });
        if scoped {
            if let Edit::Set(key) = edit {
                let mut row = previous.unwrap_or_else(|| json!({"command":command}));
                row["key"] = Value::String(key);
                self.rules.push(row);
            }
            return;
        }
        self.rules.push(match edit {
            Edit::Set(key) => {
                let mut row = json!({ "command": command, "key": key });
                if let Some(when) = previous
                    .as_ref()
                    .and_then(|r| r.get("when"))
                    .and_then(Value::as_str)
                    && when != "false"
                    && condition(command, when, cfg!(target_os = "linux")).is_some()
                {
                    row["when"] = json!(when);
                }
                row
            }
            Edit::Unassign => {
                let Some(default) = table(cfg!(target_os = "linux"))
                    .into_iter()
                    .find(|entry| entry.command == command)
                    .and_then(|entry| entry.keys.first().copied())
                else {
                    return;
                };
                json!({ "command": command, "key": chord::portable(default), "when": "false" })
            }
            Edit::Reset => return,
        });
    }

    pub(super) fn resolve(&self, linux: bool) -> Resolved {
        let table = table(linux);
        let mut result = Resolved::default();
        for (order, row) in self.rules.iter().enumerate() {
            let Some(id) = row.get("command").and_then(Value::as_str).filter(|name| {
                table.iter().any(|s| s.command == *name) || script_id::parse(name).is_some()
            }) else {
                result.ignored += 1;
                continue;
            };
            let key = row.get("key").and_then(Value::as_str);
            let when = match row.get("when") {
                None => Some("true"),
                Some(w) => w.as_str(),
            };
            if when == Some("false") && key.is_some_and(|k| !k.is_empty()) {
                result.bindings.insert(id.to_owned(), Vec::new());
                continue;
            }
            let Some(key) = key.and_then(|k| chord::for_command(id, k, linux).ok()) else {
                result.ignored += 1;
                continue;
            };
            let Some(condition) = when.and_then(|when| condition(id, when, linux)) else {
                result.ignored += 1;
                continue;
            };
            let keys = result.bindings.entry(id.to_owned()).or_default();
            if script_id::parse(id).is_some() {
                keys.retain(|other| other.condition != condition);
            } else {
                keys.clear();
            }
            keys.push(Assignment {
                key,
                order,
                condition,
            });
        }
        result
    }
}

// Only translate conditions the native client can enforce. A rule about
// an unknown context must never silently become an unrestricted binding.
fn condition(id: &str, when: &str, linux: bool) -> Option<Option<KeyBindingContextPredicate>> {
    // Running turns are checked again under the thread lock at dispatch.
    let when = match (id, when) {
        ("composer.sendAlternate", "composerFocus && turnRunning") => "composerFocus",
        (
            "thread.steerQueuedMessage",
            "!terminalFocus && (!editableFocus || composerFocus) && (isMac || !composerFocus || composerEmpty)",
        ) => "!terminalFocus && (!editableFocus || composerFocus)",
        _ => when,
    };
    if matches!(when, "true" | "isDesktop") || (when == "isMac" && !linux) {
        return Some(None);
    }
    // These three handlers inspect the raw key for repeat protection.
    if matches!(
        id,
        "request.allow" | "request.deny" | "composer.sendBackground"
    ) {
        return None;
    }
    if when.len() > 256 || !when.is_ascii() {
        return None;
    }
    let mut source = String::new();
    let mut rest = when;
    while !rest.is_empty() {
        let n = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        if n == 0 {
            let c = rest.chars().next()?;
            if !" !&|()".contains(c) {
                return None;
            }
            source.push(c);
            rest = &rest[1..];
            continue;
        }
        source.push_str(match &rest[..n] {
            // GPUI combines predicates at one node. Test the whole focus
            // path so TerminalTabs can see the focused Terminal below it.
            "terminalFocus" => "(!(!Terminal))",
            "previewFocus" => "(!(!BrowserPreview))",
            "rightPanelOpen" => "(!(!RightPanelOpen))",
            "modelPickerOpen" => "(!(!ModelPicker))",
            "composerFocus" => "(!(!((Conversation > Input) || (RemoteDraft > Input))))",
            "editableFocus" => "(!(!Input))",
            "isDesktop" | "true" => "(!OrbitNever)",
            "isWeb" | "false" => "OrbitNever",
            "isMac" => {
                if linux {
                    "OrbitNever"
                } else {
                    "(!OrbitNever)"
                }
            }
            _ => return None,
        });
        rest = &rest[n..];
    }
    Some(Some(KeyBindingContextPredicate::parse(&source).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_script_remapping_preserves_its_context_across_restarts() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("keybindings.json");
        let command = "script.run-tests.run";
        let mut file = Profile::default();
        for id in [
            "script..run",
            "script.-x.run",
            "script.A.run",
            "script.x.y.run",
            "script.1234567890123456789012345.run",
            "script.x.edit",
        ] {
            file.rules.push(json!({"command":id,"key":"mod+alt+y"}));
        }
        file.rules.push(
            json!({"command":command,"key":"mod+alt+k","when":"!terminalFocus && composerFocus"}),
        );
        file.rules
            .push(json!({"command":"script.private.run","key":"mod+alt+t","when":"unsupported"}));
        file.write(&path).unwrap();
        let mut loaded = Profile::read(&path).unwrap();
        let resolved = loaded.resolve(false);
        assert_eq!(resolved.ignored, 7);
        assert!(loaded.script_ids().any(|id| id == "private"));
        assert_eq!(
            resolved.bindings[command].last().unwrap().key,
            "secondary-alt-k"
        );
        loaded.edit(
            command,
            Edit::Set("mod+alt+y".into()),
            Some(resolved.bindings[command][0].order),
        );
        loaded.write(&path).unwrap();
        let mut restored = Profile::read(&path).unwrap();
        let resolved = restored.resolve(false);
        let assigned = resolved.bindings[command].last().unwrap();
        assert_eq!(assigned.key, "secondary-alt-y");
        assert!(assigned.condition.is_some());
        restored.edit(command, Edit::Unassign, Some(assigned.order));
        restored.write(&path).unwrap();
        assert!(
            Profile::read(&path)
                .unwrap()
                .resolve(false)
                .bindings
                .is_empty()
        );
    }

    #[test]
    fn remapping_a_script_preserves_the_other_context_and_discards_its_old_key() {
        let command = "script.tests.run";
        let terminal = json!({"command":command,"key":"mod+shift+r","when":"terminalFocus"});
        let composer = json!({"command":command,"key":"mod+alt+k","when":"composerFocus"});
        let mut file = Profile {
            rules: vec![terminal.clone(), composer],
        };
        file.edit(command, Edit::Set("mod+alt+y".into()), Some(1));
        assert!(file.rules.contains(&terminal));
        let resolved = file.resolve(false);
        let keys = &resolved.bindings[command];
        assert_eq!(
            keys.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
            ["secondary-shift-r", "secondary-alt-y"]
        );
        assert!(!file.rules.iter().any(|rule| rule["key"] == "mod+alt+k"));
        assert_eq!(file.rules.last().unwrap()["when"], "composerFocus");
        file.edit(command, Edit::Unassign, Some(1));
        assert_eq!(file.rules, vec![terminal]);
        file.edit(command, Edit::Reset, None);
        assert!(file.rules.is_empty());
    }

    #[test]
    fn profile_round_trip_preserves_unrelated_rules_and_unassigns_a_default() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("keybindings.json");
        let mut file = Profile::read(&path).unwrap();
        let future = json!({"command":"future.action","key":"mod+f8","when":"other"});
        file.rules.push(future.clone());
        file.rules
            .push(json!({"command":"chat.new","key":"unknown+f8"}));
        file.rules
            .push(json!({"command":"chat.new","key":"mod+f8"}));
        file.rules.push(json!({"command":"chat.new","key":"mod+y"}));
        file.edit("terminal.toggle", Edit::Unassign, None);
        assert_eq!(file.rules.last().unwrap()["key"], "mod+j");
        file.write(&path).unwrap();
        let mut restored = Profile::read(&path).unwrap();
        let resolved = restored.resolve(false);
        assert_eq!(
            resolved.bindings["chat.new"].last().unwrap().key,
            "secondary-y"
        );
        assert!(resolved.bindings["terminal.toggle"].is_empty());
        assert_eq!(resolved.ignored, 2);
        restored.edit("chat.new", Edit::Reset, None);
        restored.edit("terminal.toggle", Edit::Reset, None);
        assert_eq!(restored.rules, vec![future]);
        assert!(restored.resolve(false).bindings.is_empty());
    }

    #[test]
    fn corrupted_or_unbounded_profiles_are_never_loaded() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("keybindings.json");
        for bytes in [b"{".to_vec(), b"{}".to_vec(), vec![b' '; MAX_BYTES + 1]] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(Profile::read(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }
}
