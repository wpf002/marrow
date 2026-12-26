//! What the user is asked before something changes, and the changes.

use crate::browser::Browser;
use crate::job::Job;
use abi::{Error, FileKind, limits};
use alloc::format;
use alloc::string::String;
use desktop::controls::ButtonKind;
use desktop::dialog::{Answer, Dialog};
use desktop::field::Field;
use user::filesystem::{make_directory, rename, resolve, status};
use user::message;
use user::path::{is_within, join};

const FIELD: usize = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    NewFolder,
    Rename,
    Copy,
    Move,
    Delete,
}

impl Browser {
    pub fn ask(&mut self, request: Request) {
        let name = self.selected().map(|item| item.name.clone());
        let name = match (request, name) {
            (Request::NewFolder, _) => String::new(),
            (_, Some(name)) => name,
            (_, None) => return,
        };
        let name_field = |text: &str| Field::new(text, limits::FILE_NAME_BYTES);
        let folder_field = Field::new(&self.path, limits::PATH_BYTES);
        let dialog = match request {
            Request::NewFolder => Dialog::new("New Folder")
                .field("Name", name_field(""))
                .button("Create", ButtonKind::Main),
            Request::Rename => Dialog::new("Rename")
                .message(&*name)
                .field("Name", name_field(&name))
                .button("Rename", ButtonKind::Main),
            Request::Copy => Dialog::new("Copy")
                .message(&*name)
                .field("Target Folder", folder_field)
                .button("Copy", ButtonKind::Main),
            Request::Move => Dialog::new("Move")
                .message(&*name)
                .field("Target Folder", folder_field)
                .button("Move", ButtonKind::Main),
            Request::Delete => {
                let dialog = Dialog::new("Delete?")
                    .message(&*name)
                    .button("Keep", ButtonKind::Main)
                    .button("Delete", ButtonKind::Destructive);
                self.dialog = Some((request, dialog));
                return;
            }
        };
        self.dialog = Some((request, dialog.button("Cancel", ButtonKind::Other)));
    }

    pub fn answer(&mut self, answer: Answer) {
        let Some((request, dialog)) = &self.dialog else {
            return;
        };
        let (request, text) = (*request, String::from(dialog.text(FIELD)));
        match (request, answer) {
            (_, Answer::None) => {}
            (Request::Delete, Answer::Pressed(1)) => {
                self.dialog = None;
                if let Some(name) = self.selected().map(|item| item.name.clone()) {
                    let job = Job::delete(&join(&self.path, &name));
                    self.start(job, format!("Deleting {name}"), name);
                }
            }
            (
                Request::NewFolder | Request::Rename | Request::Copy | Request::Move,
                Answer::Pressed(0),
            ) => match self.change(request, &text) {
                Ok(()) => self.dialog = None,
                Err(problem) => {
                    if let Some((_, dialog)) = &mut self.dialog {
                        dialog.set_error(FIELD, problem);
                    }
                }
            },
            _ => self.dialog = None,
        }
    }

    /// Does what was asked for with the text of the field. Fails with what is wrong with that.
    fn change(&mut self, request: Request, text: &str) -> Result<(), String> {
        let describe = |error: Error| String::from(message::describe(error));
        let selected = self.selected().map(|item| item.name.clone()).unwrap_or_default();
        let source = join(&self.path, &selected);
        let is_name = matches!(request, Request::NewFolder | Request::Rename);
        if text.is_empty() {
            return Err(if is_name { "Enter a name" } else { "Enter a folder" }.into());
        }
        if is_name && (text.contains('/') || matches!(text, "." | "..")) {
            return Err("Use a name without /".into());
        }
        let target = if is_name {
            join(&self.path, text)
        } else {
            // A relative path counts from the folder that is shown.
            let folder = if text.starts_with('/') { text.into() } else { join(&self.path, text) };
            let folder = resolve(&folder).map_err(describe)?;
            if status(&folder).map_err(describe)?.kind != FileKind::Directory {
                return Err("Enter a folder, this is a file".into());
            }
            join(&folder, &selected)
        };
        if request == Request::Rename && target == source {
            return Ok(());
        }
        match status(&target) {
            Ok(_) if is_name => return Err("Choose another name, this one is taken".into()),
            Ok(_) => return Err("The folder already has this name".into()),
            Err(Error::NotFound) => {}
            Err(error) => return Err(describe(error)),
        }
        if !is_name && is_within(&target, &source) {
            return Err("Choose a folder outside of this one".into());
        }
        match request {
            Request::NewFolder => make_directory(&target).map_err(describe)?,
            Request::Rename | Request::Move => rename(&source, &target).map_err(describe)?,
            Request::Copy => {
                self.start(Job::copy(&source, &target), format!("Copying {selected}"), selected);
                return Ok(());
            }
            Request::Delete => {}
        }
        self.refresh();
        if is_name {
            self.select(text);
        }
        Ok(())
    }
}
