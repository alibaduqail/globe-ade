//! Scratch threads use ordinary history roots, one private folder per thread.
//! Only the conversations appear in the inbox.
use super::{Origin, Project, Shell, inbox::Scope};
use crate::{
    chat::scratch::Scratch,
    history::Record,
    spaces::{Profile, Settings},
};
use gpui::{AppContext, Context, Window};
use rustix::fs::{self, Mode, OFlags};
use std::path::{Path, PathBuf};

const UNAVAILABLE: &str = "Couldn’t create a private scratch folder in the Globe profile. Check its permissions or open a project.";
const IN_REPOSITORY: &str =
    "Scratch threads need a Globe profile outside a Git repository. Open a project instead.";

/// Never give the host a redirected folder. Keep its history root in settings
/// so restoring the original directory also restores the conversation.
pub(super) fn unavailable(scratch: &Scratch, settings: &mut Settings) -> Vec<Project> {
    let directory = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    let root_ok = scratch.root.parent().is_some_and(directory) && directory(&scratch.root);
    let mut missing = Vec::new();
    let active = settings.active;
    for (index, project) in std::mem::take(&mut settings.projects)
        .into_iter()
        .enumerate()
    {
        if scratch.origin(&project.root) == Origin::Scratch
            && (!root_ok || !directory(&project.root))
        {
            if index < active {
                settings.active -= 1;
            }
            missing.push(project);
        } else {
            settings.projects.push(project);
        }
    }
    settings.active = settings
        .active
        .min(settings.projects.len().saturating_sub(1));
    missing
}

#[expect(clippy::disallowed_methods, reason = "runs on the background executor")]
fn create(root: &Path) -> Result<PathBuf, &'static str> {
    let profile = root.parent().ok_or(UNAVAILABLE)?;
    let scratch = root.file_name().ok_or(UNAVAILABLE)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = fs::open(profile, flags, Mode::empty()).map_err(|_| UNAVAILABLE)?;
    let base = profile.canonicalize().map_err(|_| UNAVAILABLE)?;
    if globe_core::git::checkout_root(&base).is_some() {
        return Err(IN_REPOSITORY);
    }
    // Keep the opened directory across mkdir. A link swapped into its place
    // must never redirect the new folder to someone else's project.
    match fs::mkdirat(&parent, scratch, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(_) => return Err(UNAVAILABLE),
    }
    let dir = fs::openat(&parent, scratch, flags, Mode::empty()).map_err(|_| UNAVAILABLE)?;
    let info = fs::fstat(&dir).map_err(|_| UNAVAILABLE)?;
    if info.st_uid != rustix::process::geteuid().as_raw() || info.st_mode & 0o077 != 0 {
        return Err(UNAVAILABLE);
    }
    if globe_core::git::checkout_root(&base.join(scratch)).is_some() {
        return Err(IN_REPOSITORY);
    }
    let name = format!(
        "{}-thread-{}",
        jiff::Zoned::now().date(),
        uuid::Uuid::new_v4()
    );
    fs::mkdirat(&dir, name.as_str(), Mode::RWXU).map_err(|_| UNAVAILABLE)?;
    let folder = root.join(&name);
    if folder.canonicalize().map_err(|_| UNAVAILABLE)? != base.join(scratch).join(name) {
        return Err(UNAVAILABLE);
    }
    Ok(folder)
}

impl Shell {
    pub(super) fn project_indices(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.spaces
            .iter()
            .enumerate()
            .filter_map(|(i, space)| (space.origin != Origin::Scratch).then_some(i))
    }

    pub(super) fn new_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_scratch_with(None, window, cx);
    }

    pub(super) fn new_scratch_with(
        &mut self,
        draft: Option<Record>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_scratch_then(draft, window, cx, |_, _, _| {});
    }

    pub(super) fn new_scratch_then(
        &mut self,
        draft: Option<Record>,
        window: &mut Window,
        cx: &mut Context<Self>,
        opened: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.making_scratch {
            return;
        }
        self.leave_overlays(cx);
        self.close_finder(window, cx);
        if self.panel.is_some() {
            self.close_settings(window, cx);
        }
        let root = cx
            .try_global::<Scratch>()
            .filter(|s| {
                self.preferences
                    .as_ref()
                    .is_some_and(|p| p.parent() == s.root.parent())
            })
            .map(|scratch| scratch.root.clone());
        let welcome = self.welcome;
        let from = self.open_now();
        self.making_scratch = true;
        let folder = cx.background_spawn(async move { create(&root.ok_or(UNAVAILABLE)?) });
        cx.spawn_in(window, async move |this, cx| {
            let result = folder.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.making_scratch = false;
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if shell.reviewing_prompt_link() && !shell.browser.desktop_urls.is_empty() {
                    return;
                }
                if shell.welcome != welcome
                    || shell.open_now() != from
                    || shell.server_view().is_some()
                    || shell.importing.is_some()
                {
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    shell.browser.desktop_urls.clear();
                    return;
                }
                match result {
                    Ok(root) => {
                        shell.open_scratch(root, draft, window, cx);
                        opened(shell, window, cx);
                        #[cfg(any(target_os = "macos", target_os = "linux"))]
                        shell.resume_browser_urls(window, cx);
                    }
                    Err(why) => {
                        #[cfg(any(target_os = "macos", target_os = "linux"))]
                        shell.browser.desktop_urls.clear();
                        shell.error = Some(why);
                        shell.sidebar_collapsed = false;
                        if shell.welcome.is_some() {
                            window.focus(&shell.focus, cx);
                        } else {
                            shell.focus_page(window, cx);
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn open_scratch(
        &mut self,
        root: PathBuf,
        draft: Option<Record>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.slide = None;
        self.inbox.scope = Scope::All;
        self.error = None;
        let previous = self.open_now();
        let replace = if self.placeholder {
            Some(0)
        } else {
            // Only a known blank can disappear. A placeholder still awaiting
            // its history looks just like one, as does an unreadable archive.
            self.scratch_draft
                .and_then(|id| self.find(id))
                .filter(|&i| {
                    let [chat] = self.spaces[i].threads.as_slice() else {
                        return false;
                    };
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    if self.browser.has_window(chat.read(cx).id()) {
                        return false;
                    }
                    chat.read(cx).can_reuse()
                })
        };
        let project = Project {
            root,
            theme: self.spaces[self.active].project.theme,
            profile: Profile {
                name: "No project".into(),
                ..self.initial_profile(cx)
            },
            last_thread: None,
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        };
        let mut draft = draft.unwrap_or_else(|| project.new_thread());
        draft.project.clone_from(&project.root);
        self.insert_with_draft(draft, project, window, cx);
        let index = if let Some(index) = replace {
            self.spaces.swap_remove(index).shutdown(cx);
            index
        } else {
            self.spaces.len() - 1
        };
        self.scratch_draft = Some(self.spaces[index].id());
        self.engine.loaded(&self.spaces[index].project.root);
        if self.active != index {
            let _ = self.change_project(index, cx);
            self.last = Some(previous);
        }
        if self.welcome.is_some() {
            self.finish_welcome(window, cx);
        } else {
            self.activate(window, cx);
            self.save();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::create;

    #[test]
    fn scratch_never_creates_a_folder_inside_a_git_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: other").unwrap();
        let root = profile.join("scratch");
        assert!(create(&root).is_err());
        assert!(!root.exists());
    }
}
