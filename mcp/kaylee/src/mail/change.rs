//! The mail tools that change mail: mark read or unread, star, add or take off a label, move, archive.
//!
//! Where messages may go is checked in `imap::Changing`. Here: which messages, at most `MAX_IDS` of them from
//! one mailbox whose numbers are still the same, and the hourly limit, which counts each message changed.

use serde::Serialize;

use super::{
    Id, Mail, RENUMBERED,
    imap::{self, Kind, Mark},
    in_time_or,
};
use crate::{Result, refuse};

/// At most this many messages in one call.
pub const MAX_IDS: usize = 50;

pub enum Change {
    Read(bool),
    Star(bool),
    AddLabel(String),
    RemoveLabel,
    Move(String),
    Archive,
}

#[derive(Serialize)]
pub struct Changed {
    /// How many messages this changed.
    pub changed: usize,
    /// Already as asked, so left alone.
    pub unchanged: usize,
    /// Ids of messages that are no longer in that mailbox.
    pub not_found: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Mail {
    /// `take` counts the messages about to change against the hourly limit, or refuses.
    pub async fn change(
        &self,
        ids: &[String],
        change: Change,
        take: impl FnOnce(usize) -> Result<()>,
    ) -> Result<Changed> {
        if !(1..=MAX_IDS).contains(&ids.len()) {
            return refuse(format!("give 1 to {MAX_IDS} message ids"));
        }
        let mut parsed = Vec::new();
        for id in ids {
            let id = Id::parse(id)?;
            if !parsed.contains(&id) {
                parsed.push(id);
            }
        }
        let first = &parsed[0];
        if parsed.iter().any(|id| id.mailbox != first.mailbox || id.validity != first.validity) {
            return refuse("all ids in one call must come from the same mailbox; make one call for each mailbox");
        }
        let (mailbox, validity) = (first.mailbox.clone(), first.validity);
        let uids: Vec<u32> = parsed.iter().map(|id| id.uid).collect();

        let late = "Proton's mail app took too long to answer, so the change may or may not have been made; list the \
                    mailbox again before you try once more";
        let work = async {
            let mut view = imap::open_for_changes(&self.config, &mailbox).await?;
            let changed = self.apply(&mut view, validity, &uids, change, take).await;
            view.done().await;
            changed
        };
        in_time_or(work, late).await
    }

    async fn apply(
        &self,
        view: &mut imap::Changing,
        validity: u32,
        uids: &[u32],
        change: Change,
        take: impl FnOnce(usize) -> Result<()>,
    ) -> Result<Changed> {
        if view.validity != validity {
            return refuse(RENUMBERED);
        }
        // Every check comes before the limit counts anything.
        let act = match change {
            Change::Read(on) => Act::Set(Mark::Seen, on),
            Change::Star(on) => Act::Set(Mark::Flagged, on),
            Change::AddLabel(label) => view.may_add_label(&label).map(|()| Act::AddLabel(label))?,
            Change::RemoveLabel => view.may_remove_label().map(|()| Act::RemoveLabel)?,
            Change::Move(target) => view.may_move_to(&target).map(|()| Act::Move(target))?,
            Change::Archive => {
                let Some(archive) = view.find(Kind::Archive) else {
                    return refuse("Proton's mail app shows no Archive mailbox");
                };
                view.may_move_to(&archive).map(|()| Act::Move(archive))?
            }
        };

        let found = view.flags(uids).await?;
        let id = |uid: &u32| format!("{validity}.{uid}:{}", view.name);
        let not_found = uids.iter().filter(|uid| !found.contains_key(uid)).map(id).collect();
        let here: Vec<u32> = uids.iter().copied().filter(|uid| found.contains_key(uid)).collect();
        // Flags already as asked are left alone, so they do not count.
        let to_change: Vec<u32> = match act {
            Act::Set(Mark::Seen, on) => here.iter().copied().filter(|uid| found[uid].0 != on).collect(),
            Act::Set(Mark::Flagged, on) => here.iter().copied().filter(|uid| found[uid].1 != on).collect(),
            _ => here.clone(),
        };
        let mut note = None;
        if !to_change.is_empty() {
            take(to_change.len())?;
            match act {
                Act::Set(mark, on) => view.set(&to_change, mark, on).await?,
                Act::AddLabel(label) => view.add_label(&to_change, &label).await?,
                Act::RemoveLabel => view.remove_label(&to_change).await?,
                Act::Move(target) => {
                    view.move_to(&to_change, &target).await?;
                    note = Some(format!("The moved messages have new ids in {target}; list it to find them."));
                }
            }
        }
        Ok(Changed { changed: to_change.len(), unchanged: here.len() - to_change.len(), not_found, note })
    }
}

/// A change, checked, with its target found.
enum Act {
    Set(Mark, bool),
    AddLabel(String),
    RemoveLabel,
    Move(String),
}
