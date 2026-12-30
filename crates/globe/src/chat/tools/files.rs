use super::{Chat, Explorer, Tab, Tool};
use crate::{
    document::Edit,
    explorer::{Attach, Navigate},
};
use globe_core::git::Checked;
use gpui::{prelude::*, *};
use std::path::PathBuf;

impl Chat {
    pub(super) fn show_files(
        &mut self,
        cwd: Checked,
        file: Option<(PathBuf, Option<usize>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // If the project subfolder disappeared, an earlier visit may have
        // used the repository root. Only reuse a view of this checked folder.
        let Some((path, line)) = file else {
            if self
                .tools
                .files
                .as_ref()
                .is_none_or(|view| view.read(cx).root() != cwd.path())
            {
                self.tools.files = Some(self.explorer(cwd, window, cx));
            }
            self.tools.activate(Tool::Files);
            return;
        };
        self.tools.select(Tab::File(path.clone()));
        if let Some(view) = self.tools.previews.get(&path)
            && view.read(cx).root() == cwd.path()
        {
            if let Some(line) = line {
                view.update(cx, |view, cx| view.open_at(path, line, cx));
            } else {
                view.update(cx, Explorer::reload);
            }
            return;
        }
        let view = self.explorer(cwd, window, cx);
        self.tools.previews.insert(path.clone(), view.clone());
        view.update(cx, |view, cx| match line {
            Some(line) => view.open_at(path, line, cx),
            None => view.open(path, cx),
        });
    }

    fn explorer(
        &self,
        cwd: Checked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Explorer> {
        let project = self.thread.read(|thread| thread.record().project.clone());
        let name = project
            .file_name()
            .unwrap_or(project.as_os_str())
            .to_string_lossy()
            .into_owned();
        let chat = cx.entity();
        let files = cx.new(|cx| {
            cx.observe(&chat, move |files: &mut Explorer, chat, cx| {
                let chat = chat.read(cx);
                if chat.editable_files().as_ref() == Some(&cx.entity()) {
                    files.block_edit(chat.edit_workspace().err(), cx);
                }
            })
            .detach();
            Explorer::new(cwd.into_path(), name, window, cx).in_tabs()
        });
        cx.subscribe(&files, |chat, files, edit: &Edit, cx| {
            if chat.editable_files().as_ref() == Some(&files) {
                cx.emit(edit.clone());
            }
        })
        .detach();
        Self::subscribe_here(
            cx,
            &files,
            window,
            |chat, files, event: &Navigate, w, cx| {
                if chat.editable_files().as_ref() != Some(files) {
                    return;
                }
                match event {
                    Navigate::Browse => chat.open_tool(Tool::Files, w, cx),
                    Navigate::Open(path, line) => chat.open_file(path.clone(), *line, w, cx),
                }
            },
        )
        .detach();
        Self::subscribe_here(cx, &files, window, |chat, files, event: &Attach, w, cx| {
            if chat.editable_files().as_ref() != Some(files) {
                return;
            }
            chat.append_draft(&crate::files::mention(&event.0), w, cx);
            if chat.beside() {
                chat.focus_draft(w, cx);
            } else {
                chat.hide_tool(w, cx);
            }
        })
        .detach();
        files
    }
}
