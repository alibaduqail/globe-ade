use super::*;
use base64::prelude::*;

impl Post {
    // DMs are stored as (author, recipient). Each reader sees the other person.
    fn for_member(&self, actor: &Member) -> Option<Room> {
        match &self.room {
            Room::Direct(recipient) if *recipient == actor.id => Some(Room::Direct(self.author)),
            Room::Direct(_) if actor.id != self.author => None,
            Room::Lead if actor.role != Role::Admin => None,
            room => Some(room.clone()),
        }
    }
}

impl Data {
    pub(super) fn messages(&self, who: &Member, after: u64) -> Vec<Post> {
        self.posts
            .iter()
            .filter(|p| p.changed > after)
            .filter_map(|post| {
                let room = post.for_member(who)?;
                Some(Post {
                    room,
                    ..post.clone()
                })
            })
            .collect()
    }

    fn visible(&self, who: &Member, id: u64) -> Result<(&Post, Room), String> {
        let i = self
            .posts
            .binary_search_by_key(&id, |post| post.id)
            .map_err(|_| DENIED)?;
        let post = &self.posts[i];
        Ok((post, post.for_member(who).ok_or(DENIED)?))
    }

    pub(super) fn channel(&mut self, name: String) -> Result<(), String> {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !name.as_bytes()[0].is_ascii_alphanumeric()
        {
            return Err(
                "Use up to 64 lowercase letters, digits, hyphens or underscores for the channel."
                    .into(),
            );
        }
        if self.channels.contains(&name) || name == "pull-requests" || name.starts_with("pr-") {
            return Err(
                "Choose a channel name that isn't already in use or reserved for pull requests."
                    .into(),
            );
        }
        if self.channels.len() >= 256 {
            return Err("This team has reached its channel limit.".into());
        }
        self.channels.push(name);
        self.notify_all();
        Ok(())
    }

    fn publish(&mut self, room: &Room, author: u64) {
        for a in &mut self.accounts {
            if match room {
                Room::Direct(recipient) => a.id == author || a.id == *recipient,
                Room::Lead => a.admin(),
                _ => true,
            } {
                a.revision = self.revision
            }
        }
    }

    pub(super) fn add(
        &mut self,
        room: Room,
        author: u64,
        body: String,
        reply: Option<u64>,
        file: Option<FileInfo>,
    ) -> Result<(), String> {
        if body.len() > 32 * 1024 || body.contains('\0') || body.trim().is_empty() && file.is_none()
        {
            return Err("Write a message up to 32 KiB or attach a file.".into());
        }
        self.publish(&room, author);
        self.posts.push(Post {
            id: self.revision,
            changed: self.revision,
            room,
            author,
            time: now(),
            body,
            reply,
            file,
            reactions: vec![],
        });
        Ok(())
    }

    pub(super) fn post(
        &mut self,
        actor: &Member,
        room: Room,
        body: String,
        reply: Option<u64>,
        file: Option<(String, String)>,
    ) -> Result<Option<Vec<u8>>, String> {
        if !match &room {
            Room::Direct(peer) => {
                actor.id != *peer
                    && self
                        .accounts
                        .iter()
                        .any(|a| a.id == *peer && matches!(a.access, Access::Session(_)))
            }
            Room::Channel(name) => self.channels.contains(name),
            Room::Lead => actor.role == Role::Admin,
            Room::Pull(_) => false,
        } {
            return Err(DENIED.into());
        }
        if let Some(parent) = reply {
            let (post, scope) = self.visible(actor, parent)?;
            if post.reply.is_some() || scope != room {
                return Err(DENIED.into());
            }
        }
        let (info, bytes) = if let Some((name, contents)) = file {
            let name = name.trim();
            if matches!(name, "" | "." | "..")
                || name.len() > 255
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
            {
                return Err("Choose a file with a plain filename.".into());
            }
            if contents.len() > FILE_LIMIT.div_ceil(3) * 4 {
                return Err(TOO_LARGE.into());
            }
            let bytes = BASE64_STANDARD
                .decode(contents)
                .map_err(|_| "Invalid attachment data.")?;
            if bytes.len() > FILE_LIMIT {
                return Err(TOO_LARGE.into());
            }
            let size = bytes.len() as u64;
            let used: u64 = self
                .posts
                .iter()
                .filter_map(|p| p.file.as_ref().map(|f| f.size))
                .sum();
            if used + size > 256 * 1024 * 1024 {
                return Err("The team has filled its 256 MiB attachment allowance.".into());
            }
            (
                Some(FileInfo {
                    name: name.into(),
                    size,
                }),
                Some(bytes),
            )
        } else {
            (None, None)
        };
        self.add(room, actor.id, body, reply, info)?;
        Ok(bytes)
    }

    pub(super) fn react(&mut self, who: &Member, id: u64, emoji: String) -> Result<(), String> {
        if !matches!(emoji.as_str(), "👍" | "👀" | "🎉" | "✅" | "❤" | "❤️") {
            return Err("Choose a supported reaction.".into());
        }
        let post = self
            .posts
            .iter_mut()
            .find(|p| p.id == id && p.for_member(who).is_some())
            .ok_or(DENIED)?;
        if matches!(post.room, Room::Pull(_)) {
            return Err(DENIED.into());
        }
        if let Some((_, people)) = post.reactions.iter_mut().find(|(key, _)| *key == emoji) {
            if people.contains(&who.id) {
                people.retain(|id| *id != who.id);
                post.reactions.retain(|(_, people)| !people.is_empty());
            } else {
                people.push(who.id)
            }
        } else {
            post.reactions.push((emoji, vec![who.id]))
        }
        post.changed = self.revision;
        let author = post.author;
        let room = post.room.clone();
        self.publish(&room, author);
        Ok(())
    }

    pub(super) fn account_mut(&mut self, who: &Member) -> Result<&mut Account, String> {
        self.accounts
            .iter_mut()
            .find(|a| a.id == who.id)
            .ok_or_else(|| DENIED.into())
    }

    pub(super) fn mark(
        &mut self,
        who: &Member,
        room: Room,
        thread: Option<u64>,
        through: u64,
    ) -> Result<bool, String> {
        let (post, actual) = self.visible(who, through)?;
        if actual != room || !post.in_conversation(thread) {
            return Err(DENIED.into());
        }
        let revision = self.revision;
        let a = self.account_mut(who)?;
        let cursor = match thread {
            Some(root) => Some(a.thread_seen.entry(root).or_default()),
            None => a
                .seen
                .iter_mut()
                .find(|(r, _)| *r == room)
                .map(|(_, read)| read),
        };
        if let Some(read) = cursor {
            if *read >= through {
                return Ok(false);
            }
            *read = through;
        } else {
            a.seen.push((room, through));
        }
        a.revision = revision;
        Ok(true)
    }
}

impl Store {
    pub fn replayed_post(&self, token: &str, command: &Command) -> Result<bool, String> {
        let Command::Post {
            send_id,
            room,
            body,
            reply,
            file,
        } = command
        else {
            return Ok(false);
        };
        let actor = self.data.actor(token)?;
        let Some(&id) = actor.sent.get(send_id) else {
            return Ok(false);
        };
        let (post, _) = self.data.visible(&actor.member(), id)?;
        let same_file = match (&post.file, file) {
            (None, None) => true,
            (Some(info), Some((name, contents))) => {
                info.name == name.trim() && disk::attachment(&self.dir, id, info.size)? == *contents
            }
            _ => false,
        };
        if post.author != actor.id
            || &post.room != room
            || &post.body != body
            || &post.reply != reply
            || !same_file
        {
            return Err("This send ID already belongs to a different message.".into());
        }
        Ok(true)
    }

    pub fn file(&self, token: &str, post: u64) -> Result<(String, String), String> {
        let actor = self.identity(token)?;
        let post = self.data.visible(&actor, post)?.0;
        let info = post.file.as_ref().ok_or(DENIED)?;
        Ok((
            info.name.clone(),
            disk::attachment(&self.dir, post.id, info.size)?,
        ))
    }

    pub fn system(&mut self, room: Room, body: String) -> Result<(), String> {
        if !matches!(room, Room::Lead)
            && !matches!(room, Room::Pull(n) if self.data.pulls.iter().any(|p| p.number == n))
        {
            return Err(DENIED.into());
        }
        let mut state = self.edit()?;
        state.add(room, 0, body, None, None)?;
        self.commit(state)
    }
}
