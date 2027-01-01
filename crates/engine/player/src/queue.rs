//! Red za puštanje: čista struktura bez I/O-a.
//!
//! Drži kontekst (album/plejlista) sa redosledom puštanja (`order`, mešan ili ne),
//! ručni red (`up_next`, ima prednost), predloge koji se puštaju kad kontekst
//! ponestane (`suggested`) i istoriju.

use crate::command::{PlayContext, QueueEdit, QueueItem, QueueLocation, QueueSection, QueueSlot};
use crate::event::{PlayerEvent, QueueSnapshot};
use crate::policy::repeat::RepeatMode;
use crate::policy::shuffle::{shuffle_fresh, ShuffleMode, ShuffleStrategy};
use duckify_domain::TrackId;
use rand::Rng;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

const HISTORY_LIMIT: usize = 200;
/// How many heard songs shuffle takes into account.
pub const RECENT_LIMIT: usize = 200;
/// Songs of the list between two suggested ones.
const MIX_GAP: std::ops::RangeInclusive<usize> = 2..=4;
/// How much of each list a snapshot carries.
pub(crate) const SNAPSHOT_LIMIT: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
    /// Pozicija u `order`.
    Context(usize),
    Manual,
    Suggested,
}

#[derive(Clone, Debug)]
struct Entry {
    item: QueueItem,
    origin: Origin,
}

/// What came of a [`QueueEdit`].
#[derive(Debug, PartialEq)]
pub struct Applied {
    /// What comes next may be another song now, so the snapshot has to go out.
    pub changed: bool,
    /// Goes out before the snapshot.
    pub event: Option<PlayerEvent>,
}

impl From<bool> for Applied {
    fn from(changed: bool) -> Self {
        Self {
            changed,
            event: None,
        }
    }
}

#[derive(Debug)]
pub struct Queue {
    context: PlayContext,
    items: Vec<QueueItem>,
    /// Redosled puštanja: indeksi u `items`.
    order: Vec<usize>,
    /// Poslednja pozicija u `order` koja je puštena iz konteksta.
    cursor: Option<usize>,
    up_next: VecDeque<QueueItem>,
    /// Played once the context runs out. Not part of it: repeat and shuffle leave
    /// these alone.
    suggested: VecDeque<QueueItem>,
    /// Grows with every new context.
    context_id: u64,
    current: Option<Entry>,
    history: Vec<Entry>,
    /// Songs heard in any list, the newest first. Unlike `history` without those that
    /// were skipped over.
    recent: VecDeque<TrackId>,
    repeat: RepeatMode,
    shuffle: ShuffleMode,
    strategy: Arc<dyn ShuffleStrategy>,
    rng: rand::rngs::StdRng,
}

impl Queue {
    pub fn new(strategy: Arc<dyn ShuffleStrategy>) -> Self {
        use rand::SeedableRng;
        Self::with_rng(strategy, rand::rngs::StdRng::from_entropy())
    }

    /// Za testove: determinističko mešanje.
    pub fn with_rng(strategy: Arc<dyn ShuffleStrategy>, rng: rand::rngs::StdRng) -> Self {
        Self {
            context: PlayContext::None,
            items: Vec::new(),
            order: Vec::new(),
            cursor: None,
            up_next: VecDeque::new(),
            suggested: VecDeque::new(),
            context_id: 0,
            current: None,
            history: Vec::new(),
            recent: VecDeque::new(),
            repeat: RepeatMode::Off,
            shuffle: ShuffleMode::Off,
            strategy,
            rng,
        }
    }

    /// Makes a change that leaves the current song alone.
    pub fn apply(&mut self, edit: QueueEdit) -> Applied {
        let changed = match edit {
            QueueEdit::SetRecent(tracks) => {
                self.set_recent(tracks);
                false
            }
            QueueEdit::SetShuffle(mode) => {
                self.set_shuffle(mode);
                return Applied {
                    changed: true,
                    event: Some(PlayerEvent::ShuffleChanged(mode)),
                };
            }
            QueueEdit::SetRepeat(mode) => {
                self.set_repeat(mode);
                return Applied {
                    changed: true,
                    event: Some(PlayerEvent::RepeatChanged(mode)),
                };
            }
            QueueEdit::MixIn(items) => self.mix_in(items),
            QueueEdit::KeepMixedIn(id) => self.keep_mixed_in(&id),
            QueueEdit::Enqueue(items) => {
                self.enqueue(items);
                true
            }
            QueueEdit::PlayNext(items) => {
                self.play_next(items);
                true
            }
            QueueEdit::Suggest { context_id, tracks } => self.suggest(context_id, tracks),
            QueueEdit::Clear => {
                self.clear_up_next();
                true
            }
            QueueEdit::Remove(location) => self.remove(location),
            QueueEdit::Move { from, to } => self.move_to(from, to),
        };
        changed.into()
    }

    pub fn context(&self) -> &PlayContext {
        &self.context
    }

    pub fn current(&self) -> Option<&QueueItem> {
        self.current.as_ref().map(|e| &e.item)
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn shuffle(&self) -> ShuffleMode {
        self.shuffle
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    /// Novi kontekst; `items[start]` postaje trenutna. Ručni red ostaje.
    pub fn set_context(
        &mut self,
        items: Vec<QueueItem>,
        start: usize,
        context: PlayContext,
    ) -> Option<&QueueItem> {
        self.new_context(items, context);
        if self.items.is_empty() {
            return None;
        }
        let start = start.min(self.items.len() - 1);
        self.rebuild_order(Some(start));
        let pos = self.order.iter().position(|&i| i == start).unwrap_or(0);
        self.start_at(pos)
    }

    /// New context from its beginning: the first song, or any with shuffle on.
    pub fn set_context_from_start(
        &mut self,
        items: Vec<QueueItem>,
        context: PlayContext,
    ) -> Option<&QueueItem> {
        self.new_context(items, context);
        if self.items.is_empty() {
            return None;
        }
        self.rebuild_order(None);
        self.start_at(0)
    }

    /// New context whose first song is the one that is current already: that one stays,
    /// also out of the history. `false` (and no change) if it is another one.
    pub fn go_on_with(&mut self, items: &[QueueItem], context: &PlayContext) -> bool {
        let first = items.first().map(|i| &i.id);
        if first.is_none() || first != self.current().map(|i| &i.id) {
            return false;
        }
        self.current = None;
        self.new_context(items.to_vec(), context.clone());
        self.rebuild_order(Some(0));
        self.set_current_from_context(0);
        true
    }

    /// Takes over the queue of another device: the first track is the current one, and the
    /// order stays as it is there, whatever shuffle says here.
    pub fn adopt(&mut self, tracks: Vec<TrackId>) {
        let first = tracks.first();
        if first.is_some() && first == self.current().map(|i| &i.id) {
            self.current = None;
        }
        let items = tracks.into_iter().map(QueueItem::new).collect();
        self.new_context(items, PlayContext::None);
        self.order = (0..self.items.len()).collect();
        if !self.items.is_empty() {
            self.start_at(0);
        }
    }

    fn start_at(&mut self, pos: usize) -> Option<&QueueItem> {
        self.set_current_from_context(pos);
        self.note_heard();
        self.current()
    }

    fn new_context(&mut self, items: Vec<QueueItem>, context: PlayContext) {
        self.push_current_to_history();
        // Pozicije u istoriji važe samo za stari kontekst.
        self.detach_history();
        self.suggested.clear();
        self.context_id += 1;
        self.context = context;
        self.items = items;
        self.order.clear();
        self.cursor = None;
    }

    /// Songs heard before this run of the app, the newest first.
    pub fn set_recent(&mut self, tracks: Vec<TrackId>) {
        self.recent = tracks.into();
        self.recent.truncate(RECENT_LIMIT);
    }

    /// Šta bi `advance(false)` vratio, bez menjanja reda (za preload).
    pub fn peek_next(&self) -> Option<&QueueItem> {
        if self.repeat == RepeatMode::One {
            if let Some(c) = &self.current {
                return Some(&c.item);
            }
        }
        self.peek_skip()
    }

    /// The track that the "Next" button leads to: repeat one does not hold it back.
    pub fn peek_skip(&self) -> Option<&QueueItem> {
        if let Some(m) = self.up_next.front() {
            return Some(m);
        }
        match self.next_context_pos() {
            Some(p) => Some(&self.items[self.order[p]]),
            None => self.suggested.front(),
        }
    }

    /// Prelazi na sledeću pesmu. `user = true` (dugme "Next") preskače `RepeatMode::One`.
    pub fn advance(&mut self, user: bool) -> Option<&QueueItem> {
        self.step(user);
        self.note_heard();
        self.current()
    }

    fn step(&mut self, user: bool) -> Option<&QueueItem> {
        if !user && self.repeat == RepeatMode::One && self.current.is_some() {
            return self.current();
        }
        if let Some(item) = self.up_next.pop_front() {
            self.push_current_to_history();
            self.current = Some(Entry {
                item,
                origin: Origin::Manual,
            });
            return self.current();
        }
        match self.next_context_pos() {
            Some(pos) => {
                self.push_current_to_history();
                self.set_current_from_context(pos);
                self.current()
            }
            None => {
                self.push_current_to_history();
                self.current = self.suggested.pop_front().map(|item| Entry {
                    item,
                    origin: Origin::Suggested,
                });
                self.current()
            }
        }
    }

    /// Skips ahead to `target`; the tracks in between go to history. `None` (and no
    /// change) if it is not among the upcoming ones.
    pub fn advance_to(&mut self, target: &TrackId) -> Option<&QueueItem> {
        let steps = self.upcoming().position(|i| i.id == *target)?;
        self.skip(steps)
    }

    /// Like [`Self::advance_to`], for the song that stands at `location`: the same song
    /// can be in the queue more than once. If the queue changed since it was drawn, the
    /// closest copy counts.
    pub fn skip_to(&mut self, location: &QueueLocation) -> Option<&QueueItem> {
        let slot = location.slot();
        let place = slot.index.saturating_add(match slot.section {
            QueueSection::Manual => 0,
            QueueSection::Context => self.up_next.len(),
            QueueSection::Suggested => {
                self.up_next.len() + self.order.len().saturating_sub(self.upcoming_start())
            }
        });
        let copies = self.upcoming().enumerate();
        let steps = copies
            .filter(|(_, i)| i.id == *location.track_id())
            .map(|(n, _)| n)
            .min_by_key(|n| n.abs_diff(place))?;
        self.skip(steps)
    }

    /// Goes on past `between` songs.
    fn skip(&mut self, between: usize) -> Option<&QueueItem> {
        for _ in 0..=between {
            self.step(true);
        }
        self.note_heard();
        self.current()
    }

    /// Every song that is still to come, in the order they play.
    fn upcoming(&self) -> impl Iterator<Item = &QueueItem> {
        let context = self.order.iter().skip(self.upcoming_start());
        // Repeating the context never gets to them.
        let suggested = if self.repeats_context() {
            0
        } else {
            self.suggested.len()
        };
        self.up_next
            .iter()
            .chain(context.map(|&i| &self.items[i]))
            .chain(self.suggested.iter().take(suggested))
    }

    fn repeats_context(&self) -> bool {
        self.repeat == RepeatMode::All && !self.order.is_empty()
    }

    /// Another device that has our queue went on to `target` by itself. Unlike with
    /// [`Self::advance_to`], tracks queued by hand that it did not know about stay for
    /// later, and the context may start again. `None` (and no change) if `target` is
    /// not among the upcoming ones.
    pub fn follow_to(&mut self, target: &TrackId) -> Option<&QueueItem> {
        let mut waiting = VecDeque::new();
        if !self.up_next.iter().any(|i| i.id == *target) {
            std::mem::swap(&mut waiting, &mut self.up_next);
        }
        let found = if self.peek_skip().is_some_and(|i| i.id == *target) {
            self.advance(true).is_some()
        } else {
            self.advance_to(target).is_some()
        };
        self.up_next.append(&mut waiting);
        self.current().filter(|_| found)
    }

    /// The next track was queued by hand.
    pub fn next_is_manual(&self) -> bool {
        !self.up_next.is_empty()
    }

    /// The track that `previous` goes back to.
    pub fn peek_previous(&self) -> Option<&QueueItem> {
        self.history.last().map(|e| &e.item)
    }

    /// Vraća se na prethodnu pesmu iz istorije.
    pub fn previous(&mut self) -> Option<&QueueItem> {
        let prev = self.history.pop()?;
        if let Some(cur) = self.current.take() {
            match cur.origin {
                Origin::Manual => self.up_next.push_front(cur.item),
                Origin::Suggested => self.suggested.push_front(cur.item),
                // Da "Next" posle ovoga vrati baš na pesmu sa koje smo se vratili.
                Origin::Context(pos) => self.cursor = pos.checked_sub(1),
            }
        }
        if let Origin::Context(pos) = prev.origin {
            self.cursor = Some(pos);
        }
        self.current = Some(prev);
        self.current()
    }

    /// Goes back to `target`, the `back`-th track of the history counted from the most
    /// recent one (1). The tracks in between come up again after it. `None` (and no
    /// change) if it is not in the history.
    pub fn back_to(&mut self, back: usize, target: &TrackId) -> Option<&QueueItem> {
        let is_target = |i: &usize| self.history[*i].item.id == *target;
        // The history may have moved on since the list was drawn.
        let index = self
            .history
            .len()
            .checked_sub(back)
            .filter(|i| *i < self.history.len())
            .filter(is_target)
            .or_else(|| (0..self.history.len()).rev().find(is_target))?;
        while self.history.len() > index {
            self.previous()?;
        }
        self.current()
    }

    /// Adds tracks to play once the context runs out. `context_id` is the one they
    /// were found for: `false` (and no change) if the context is another one by now.
    pub fn suggest(&mut self, context_id: u64, items: Vec<QueueItem>) -> bool {
        if context_id != self.context_id {
            return false;
        }
        self.suggested.extend(items);
        true
    }

    pub fn enqueue(&mut self, items: impl IntoIterator<Item = QueueItem>) {
        self.up_next.extend(items);
    }

    /// Ubacuje odmah posle trenutne, u datom redosledu.
    pub fn play_next(&mut self, items: Vec<QueueItem>) {
        for item in items.into_iter().rev() {
            self.up_next.push_front(item);
        }
    }

    pub fn clear_up_next(&mut self) {
        self.up_next.clear();
    }

    /// Uklanja jednu stavku iz snapshot reda. Identifikator sprečava da zastareo
    /// meni ukloni drugu pesmu ako se red promenio dok je meni bio otvoren.
    pub fn remove(&mut self, location: QueueLocation) -> bool {
        self.take(&location).is_some()
    }

    /// Moves an upcoming song; one that goes to another list becomes a part of it.
    /// `false` (and no change) if the queue is another one than when it was grabbed.
    pub fn move_to(&mut self, from: QueueLocation, to: QueueSlot) -> bool {
        if from.slot() == to {
            return false;
        }
        if let (QueueLocation::Context { index, track_id }, QueueSection::Context) =
            (&from, to.section)
        {
            // Only the order changes: without shuffle the list is again as it was.
            let Some(position) = self.context_position(*index, track_id) else {
                return false;
            };
            let item = self.order.remove(position);
            let target = (self.upcoming_start() + to.index).min(self.order.len());
            self.order.insert(target, item);
            self.move_history(|p| {
                Some(match p {
                    p if p == position => target,
                    p => {
                        let p = p - usize::from(p > position);
                        p + usize::from(p >= target)
                    }
                })
            });
            return true;
        }
        let Some(item) = self.take(&from) else {
            return false;
        };
        match to.section {
            QueueSection::Manual => {
                let index = to.index.min(self.up_next.len());
                self.up_next.insert(index, item);
            }
            QueueSection::Suggested => {
                let index = to.index.min(self.suggested.len());
                self.suggested.insert(index, item);
            }
            QueueSection::Context => {
                let position = (self.upcoming_start() + to.index).min(self.order.len());
                self.insert_in_context(position, item);
            }
        }
        true
    }

    /// Takes an upcoming song out of its list. `None` (and no change) if it is no
    /// longer there.
    fn take(&mut self, location: &QueueLocation) -> Option<QueueItem> {
        let mut item = match location {
            QueueLocation::Manual { index, track_id } => {
                self.up_next.get(*index).filter(|i| i.id == *track_id)?;
                self.up_next.remove(*index)?
            }
            QueueLocation::Suggested { index, track_id } => {
                self.suggested.get(*index).filter(|i| i.id == *track_id)?;
                self.suggested.remove(*index)?
            }
            QueueLocation::Context { index, track_id } => {
                let position = self.context_position(*index, track_id)?;
                let item_index = self.order.remove(position);
                for index in &mut self.order {
                    *index -= usize::from(*index > item_index);
                }
                // Uz "ponovi sve" istorija može da sadrži pozicije iza trenutne.
                self.move_history(|p| (p != position).then(|| p - usize::from(p > position)));
                self.items.remove(item_index)
            }
        };
        // Only a part of the list that smart shuffle filled.
        item.mixed_in = false;
        Some(item)
    }

    /// Puts `item` in the list, behind the song it now follows, so it stays about there
    /// without shuffle too.
    fn insert_in_context(&mut self, position: usize, item: QueueItem) {
        let before = position.checked_sub(1).map(|p| self.order[p]);
        let item_index = before.map_or(0, |i| i + 1);
        for index in &mut self.order {
            *index += usize::from(*index >= item_index);
        }
        self.items.insert(item_index, item);
        self.order.insert(position, item_index);
        self.move_history(|p| Some(p + usize::from(p >= position)));
    }

    /// Position in `order` of the upcoming song at `index`, if it is still `track_id`.
    fn context_position(&self, index: usize, track_id: &TrackId) -> Option<usize> {
        let position = self.upcoming_start().checked_add(index)?;
        let item = *self.order.get(position)?;
        (self.items[item].id == *track_id).then_some(position)
    }

    /// New positions in `order` for the history; `None` = no longer in the list.
    fn move_history(&mut self, moved: impl Fn(usize) -> Option<usize>) {
        for entry in &mut self.history {
            if let Origin::Context(p) = entry.origin {
                entry.origin = moved(p).map_or(Origin::Manual, Origin::Context);
            }
        }
    }

    /// Uključuje/isključuje mešanje; trenutna pesma ostaje, menja se šta sledi.
    /// Between plain and smart shuffle the order stays, only suggested songs go.
    pub fn set_shuffle(&mut self, mode: ShuffleMode) {
        let before = std::mem::replace(&mut self.shuffle, mode);
        if before == mode {
            return;
        }
        if before == ShuffleMode::Smart {
            self.drop_mixed_in();
        }
        if before.is_on() == mode.is_on() {
            return;
        }
        if self.items.is_empty() {
            return;
        }
        let cur_idx = match &self.current {
            Some(Entry {
                origin: Origin::Context(p),
                ..
            }) => Some(self.order[*p]),
            _ => self.cursor.map(|p| self.order[p]),
        };
        self.rebuild_order(cur_idx);
        let new_pos = cur_idx.and_then(|i| self.order.iter().position(|&o| o == i));
        self.cursor = new_pos;
        if let Some(Entry {
            origin: Origin::Context(p),
            ..
        }) = &mut self.current
        {
            *p = new_pos.unwrap_or(0);
        }
        // Stare pozicije u istoriji više ne važe za novi redosled.
        self.detach_history();
    }

    /// Spreads suggested songs between the upcoming ones, after those already mixed in.
    /// The next song stays the next one. Songs without a place are left out; `false`
    /// if nothing changed.
    pub fn mix_in(&mut self, items: Vec<QueueItem>) -> bool {
        if self.shuffle != ShuffleMode::Smart || self.context.is_podcast() {
            return false;
        }
        let start = self.upcoming_start();
        let last = (start..self.order.len()).rfind(|&p| self.items[self.order[p]].mixed_in);
        let mut place = last.map_or(start, |p| p + 1);
        let mut present: HashSet<TrackId> = self.items.iter().map(|i| i.id.clone()).collect();
        let mut changed = false;
        for mut item in items {
            if !present.insert(item.id.clone()) {
                continue;
            }
            place += self.rng.gen_range(MIX_GAP);
            if place > self.order.len() {
                break;
            }
            item.mixed_in = true;
            // After a repeat of the list, played tracks can stand behind this place.
            self.move_history(|p| Some(p + usize::from(p >= place)));
            self.order.insert(place, self.items.len());
            self.items.push(item);
            place += 1;
            changed = true;
        }
        changed
    }

    /// The suggested song now belongs to the list, so it stays without smart shuffle.
    pub fn keep_mixed_in(&mut self, id: &TrackId) -> bool {
        let current = self.current.as_mut().map(|e| &mut e.item);
        let history = self.history.iter_mut().map(|e| &mut e.item);
        let mut changed = false;
        for item in self.items.iter_mut().chain(current).chain(history) {
            if item.mixed_in && item.id == *id {
                item.mixed_in = false;
                changed = true;
            }
        }
        changed
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        let upcoming = self
            .order
            .iter()
            .skip(self.upcoming_start())
            .take(SNAPSHOT_LIMIT);
        let suggested = if self.repeats_context() {
            0
        } else {
            SNAPSHOT_LIMIT
        };
        let older = self.history.len().saturating_sub(SNAPSHOT_LIMIT);
        QueueSnapshot {
            context_id: self.context_id,
            context: self.context.clone(),
            current: self.current().map(|i| i.id.clone()),
            up_next: self.up_next.iter().map(|i| i.id.clone()).collect(),
            next_in_context: upcoming
                .clone()
                .map(|&i| self.items[i].id.clone())
                .collect(),
            mixed_in: self
                .current()
                .into_iter()
                .chain(upcoming.map(|&i| &self.items[i]))
                .filter(|i| i.mixed_in)
                .map(|i| i.id.clone())
                .collect(),
            suggested: self
                .suggested
                .iter()
                .take(suggested)
                .map(|i| i.id.clone())
                .collect(),
            history: self.history[older..]
                .iter()
                .map(|e| e.item.id.clone())
                .collect(),
        }
    }

    // --- interno ---

    /// Pozicija u `order` prve pesme koja tek dolazi iz konteksta.
    fn upcoming_start(&self) -> usize {
        self.cursor.map_or(0, |c| c + 1)
    }

    /// Takes suggested songs out of the list; the rest keeps its order. One that plays
    /// now goes on, and the list continues after it.
    fn drop_mixed_in(&mut self) {
        if !self.items.iter().any(|i| i.mixed_in) {
            return;
        }
        let kept_until = |end: usize| {
            let before = self.order[..end].iter();
            before.filter(|&&i| !self.items[i].mixed_in).count()
        };
        let cursor = kept_until(self.upcoming_start()).checked_sub(1);
        let origin = self.current.as_ref().map(|e| match &e.origin {
            Origin::Context(_) if e.item.mixed_in => Origin::Manual,
            Origin::Context(p) => Origin::Context(kept_until(*p)),
            other => other.clone(),
        });
        // New index of every song that stays.
        let mut next = 0..;
        let moved: Vec<Option<usize>> = self
            .items
            .iter()
            .map(|i| if i.mixed_in { None } else { next.next() })
            .collect();
        self.order = self.order.iter().filter_map(|&i| moved[i]).collect();
        self.items.retain(|i| !i.mixed_in);
        self.cursor = cursor;
        if let (Some(entry), Some(origin)) = (&mut self.current, origin) {
            entry.origin = origin;
        }
        self.detach_history();
    }

    /// Istorija ostaje, ali više ne pokazuje na pozicije u `order`.
    fn detach_history(&mut self) {
        for entry in &mut self.history {
            entry.origin = Origin::Manual;
        }
    }

    fn next_context_pos(&self) -> Option<usize> {
        if self.order.is_empty() {
            return None;
        }
        let next = self.upcoming_start();
        if next < self.order.len() {
            Some(next)
        } else if self.repeat == RepeatMode::All {
            Some(0)
        } else {
            None
        }
    }

    fn set_current_from_context(&mut self, pos: usize) {
        self.cursor = Some(pos);
        self.current = Some(Entry {
            item: self.items[self.order[pos]].clone(),
            origin: Origin::Context(pos),
        });
    }

    fn note_heard(&mut self) {
        let Some(id) = self.current.as_ref().map(|e| e.item.id.clone()) else {
            return;
        };
        self.recent.retain(|r| *r != id);
        self.recent.push_front(id);
        self.recent.truncate(RECENT_LIMIT);
    }

    fn push_current_to_history(&mut self) {
        if let Some(cur) = self.current.take() {
            self.history.push(cur);
            if self.history.len() > HISTORY_LIMIT {
                self.history.remove(0);
            }
        }
    }

    /// Pravi `order`; kad je mešanje uključeno, `first` (ako je dat) ide prvi.
    /// A podcast is never shuffled.
    fn rebuild_order(&mut self, first: Option<usize>) {
        self.order = (0..self.items.len()).collect();
        if !self.shuffle.is_on() || self.context.is_podcast() {
            return;
        }
        if let Some(f) = first {
            self.order.swap(0, f);
        }
        shuffle_fresh(
            self.strategy.as_ref(),
            &mut self.order,
            &self.items,
            &self.recent,
            first.is_some(),
            &mut self.rng,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::shuffle::RandomShuffle;
    use duckify_domain::TrackId;
    use rand::SeedableRng;

    fn q() -> Queue {
        Queue::with_rng(
            Arc::new(RandomShuffle),
            rand::rngs::StdRng::seed_from_u64(7),
        )
    }

    fn items(n: usize) -> Vec<QueueItem> {
        (0..n)
            .map(|i| QueueItem::new(TrackId::new(format!("t{i}"))))
            .collect()
    }

    fn id(q: Option<&QueueItem>) -> Option<String> {
        q.map(|i| i.id.to_string())
    }

    #[test]
    fn skips_to_the_chosen_copy_of_a_song() {
        let at = |index, id: &str| QueueLocation::Context {
            index,
            track_id: id.into(),
        };
        let list = || ["a", "x", "b", "x", "c"].map(|t| QueueItem::new(t.into()));
        let mut q = q();
        q.set_context(list().into(), 0, PlayContext::None);
        q.enqueue(vec![QueueItem::new("x".into())]);
        assert_eq!(id(q.skip_to(&at(2, "x"))), Some("x".into()));
        assert_eq!(q.snapshot().next_in_context, vec![TrackId::new("c")]);
        // The list moved on since it was drawn: the copy closest to that place.
        q.set_context(list().into(), 1, PlayContext::None);
        assert_eq!(id(q.skip_to(&at(3, "x"))), Some("x".into()));
        assert_eq!(q.snapshot().next_in_context, vec![TrackId::new("c")]);
        assert_eq!(q.skip_to(&at(0, "a")), None);
        assert_eq!(id(q.current()), Some("x".into()));
    }

    #[test]
    fn plays_in_order_and_ends() {
        let mut q = q();
        assert_eq!(
            id(q.set_context(items(3), 1, PlayContext::None)),
            Some("t1".into())
        );
        assert_eq!(id(q.peek_next()), Some("t2".into()));
        assert_eq!(id(q.advance(false)), Some("t2".into()));
        assert_eq!(q.peek_next(), None);
        assert_eq!(q.advance(false), None);
        assert_eq!(q.current(), None);
    }

    #[test]
    fn repeat_all_wraps_and_repeat_one_stays() {
        let mut q = q();
        q.set_context(items(2), 1, PlayContext::None);
        q.set_repeat(RepeatMode::All);
        assert_eq!(id(q.advance(false)), Some("t0".into()));
        q.set_repeat(RepeatMode::One);
        assert_eq!(id(q.peek_next()), Some("t0".into()));
        assert_eq!(id(q.advance(false)), Some("t0".into()));
        assert_eq!(id(q.advance(true)), Some("t1".into()));
    }

    #[test]
    fn manual_queue_has_priority_and_context_resumes() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::None);
        q.enqueue(vec![QueueItem::new("m1".into())]);
        q.play_next(vec![QueueItem::new("m0".into())]);
        assert_eq!(
            q.snapshot().up_next,
            vec![TrackId::new("m0"), TrackId::new("m1")]
        );
        assert_eq!(id(q.advance(false)), Some("m0".into()));
        assert_eq!(id(q.advance(false)), Some("m1".into()));
        assert_eq!(id(q.advance(false)), Some("t1".into()));
    }

    #[test]
    fn previous_walks_back_and_restores_manual() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::None);
        q.enqueue(vec![QueueItem::new("m".into())]);
        q.advance(false); // m
        q.advance(false); // t1
        assert_eq!(id(q.previous()), Some("m".into()));
        assert_eq!(id(q.previous()), Some("t0".into()));
        // m je vraćen u ručni red, pa sledeći opet ide m, pa t1
        assert_eq!(id(q.advance(false)), Some("m".into()));
        assert_eq!(id(q.advance(false)), Some("t1".into()));
    }

    #[test]
    fn shuffle_keeps_current_first_and_covers_all() {
        let mut q = q();
        q.set_context(items(10), 4, PlayContext::None);
        q.set_shuffle(ShuffleMode::On);
        assert_eq!(id(q.current()), Some("t4".into()));
        let mut seen = vec![q.current().unwrap().id.clone()];
        while let Some(i) = q.advance(false) {
            seen.push(i.id.clone());
        }
        seen.sort();
        let mut all: Vec<_> = items(10).into_iter().map(|i| i.id).collect();
        all.sort();
        assert_eq!(seen, all);
    }

    #[test]
    fn a_podcast_is_heard_in_its_order() {
        let podcast = PlayContext::Album(duckify_domain::AlbumId::show("s"));
        let mut q = q();
        q.set_shuffle(ShuffleMode::Smart);
        q.set_context(items(8), 0, podcast);
        assert!(!q.mix_in(vec![QueueItem::new("x".into())]));
        q.set_shuffle(ShuffleMode::On);
        for item in &items(8)[1..] {
            assert_eq!(q.advance(false).unwrap().id, item.id);
        }
    }

    #[test]
    fn from_start_is_the_first_song_or_any_with_shuffle() {
        let mut q = q();
        let first = q.set_context_from_start(items(10), PlayContext::None);
        assert_eq!(id(first), Some("t0".into()));
        assert_eq!(q.snapshot().next_in_context.len(), 9);
        q.set_shuffle(ShuffleMode::On);
        let starts: HashSet<_> = (0..20)
            .map(|_| id(q.set_context_from_start(items(10), PlayContext::None)))
            .collect();
        assert!(starts.len() > 3, "{starts:?}");
        assert_eq!(q.snapshot().next_in_context.len(), 9);
        assert_eq!(q.set_context_from_start(vec![], PlayContext::None), None);
    }

    #[test]
    fn a_list_played_again_starts_with_songs_not_heard_lately() {
        let (mut early, rounds) = (0, 50);
        for seed in 0..rounds {
            let rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut q = Queue::with_rng(Arc::new(RandomShuffle), rng);
            q.set_shuffle(ShuffleMode::On);
            q.set_context_from_start(items(20), PlayContext::SavedTracks);
            while q.advance(false).is_some() {}
            let last: Vec<_> = q.recent.iter().take(5).cloned().collect();
            // Another list has the same songs.
            q.set_context_from_start(items(20), PlayContext::None);
            let next = q.snapshot().next_in_context;
            let start = q.current().map(|i| &i.id).into_iter().chain(&next).take(5);
            early += start.filter(|t| last.contains(t)).count();
        }
        // Pure chance gives 1.25 of the last five songs among the first five.
        assert!((early as f64) < 0.5 * rounds as f64, "{early}");
    }

    #[test]
    fn songs_skipped_over_were_not_heard() {
        let mut q = q();
        q.set_recent(vec!["old".into(), "t0".into()]);
        q.set_context(items(5), 0, PlayContext::None);
        q.advance_to(&"t3".into());
        let recent: Vec<_> = q.recent.iter().map(|t| t.as_str()).collect();
        assert_eq!(recent, ["t3", "t0", "old"]);
    }

    #[test]
    fn unshuffle_continues_after_current_in_original_order() {
        let mut q = q();
        q.set_context(items(10), 0, PlayContext::None);
        q.set_shuffle(ShuffleMode::On);
        q.advance(false);
        let cur = q.current().unwrap().id.clone();
        q.set_shuffle(ShuffleMode::Off);
        let n: usize = cur.as_str()[1..].parse().unwrap();
        let expected = (n + 1 < 10).then(|| format!("t{}", n + 1));
        assert_eq!(id(q.peek_next()), expected);
    }

    #[test]
    fn going_back_into_an_older_context_is_safe_and_returns() {
        let mut q = q();
        q.set_context(items(10), 8, PlayContext::None);
        q.set_context(
            vec![QueueItem::new("n0".into()), QueueItem::new("n1".into())],
            0,
            PlayContext::None,
        );
        assert_eq!(id(q.previous()), Some("t8".into()));
        assert_eq!(
            q.snapshot().next_in_context,
            vec![TrackId::new("n0"), TrackId::new("n1")]
        );
        q.set_shuffle(ShuffleMode::On);
        q.set_shuffle(ShuffleMode::Off);
        assert_eq!(id(q.advance(true)), Some("n0".into()));
        assert_eq!(id(q.advance(true)), Some("n1".into()));
    }

    #[test]
    fn next_after_previous_returns_to_the_same_track() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::None);
        q.enqueue(vec![QueueItem::new("m".into())]);
        q.advance(true); // m
        q.advance(true); // t1
        assert_eq!(id(q.previous()), Some("m".into()));
        assert_eq!(id(q.advance(true)), Some("t1".into()));
    }

    fn suggest(q: &mut Queue, ids: &[&str]) {
        let items = ids.iter().map(|i| QueueItem::new((*i).into())).collect();
        assert!(q.suggest(q.snapshot().context_id, items));
    }

    #[test]
    fn suggestions_play_after_the_context_and_never_mix_with_it() {
        let mut q = q();
        q.set_context(items(2), 0, PlayContext::None);
        suggest(&mut q, &["s0", "s1", "s2"]);
        q.set_shuffle(ShuffleMode::On);
        q.set_shuffle(ShuffleMode::Off);
        assert_eq!(q.snapshot().next_in_context, vec![TrackId::new("t1")]);
        assert_eq!(id(q.advance(false)), Some("t1".into()));
        assert_eq!(id(q.peek_next()), Some("s0".into()));
        assert_eq!(id(q.advance(false)), Some("s0".into()));
        q.enqueue(vec![QueueItem::new("m".into())]);
        assert_eq!(id(q.advance(false)), Some("m".into()));
        assert!(q.remove(QueueLocation::Suggested {
            index: 0,
            track_id: "s1".into(),
        }));
        assert_eq!(id(q.advance_to(&"s2".into())), Some("s2".into()));
        assert_eq!(q.advance(false), None);
        // Found only after the end: playback can go on.
        suggest(&mut q, &["s3"]);
        assert_eq!(id(q.advance(true)), Some("s3".into()));
    }

    #[test]
    fn repeat_all_goes_around_without_the_suggestions() {
        let mut q = q();
        q.set_context(items(2), 1, PlayContext::None);
        suggest(&mut q, &["s0"]);
        q.set_repeat(RepeatMode::All);
        assert!(q.snapshot().suggested.is_empty());
        assert_eq!(id(q.advance(false)), Some("t0".into()));
        q.set_repeat(RepeatMode::Off);
        assert_eq!(q.snapshot().suggested, vec![TrackId::new("s0")]);
    }

    #[test]
    fn a_new_context_can_go_on_from_the_current_song() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::SavedTracks);
        q.advance(true); // t1
        let old = q.snapshot().context_id;
        let song = |s: &str| QueueItem::new(s.into());
        assert!(!q.go_on_with(&[song("t0"), song("r1")], &PlayContext::None));
        assert!(!q.go_on_with(&[], &PlayContext::None));
        assert_eq!(q.snapshot().context_id, old);

        q.set_shuffle(ShuffleMode::On);
        assert!(q.go_on_with(&[song("t1"), song("r1")], &PlayContext::None));
        let s = q.snapshot();
        assert_ne!(s.context_id, old);
        assert_eq!(s.current, Some("t1".into()));
        assert_eq!(s.next_in_context, vec![TrackId::new("r1")]);
        assert_eq!(s.history, vec![TrackId::new("t0")]);
        assert_eq!(id(q.advance(false)), Some("r1".into()));
    }

    #[test]
    fn suggestions_belong_to_their_context() {
        let mut q = q();
        q.set_context(items(2), 0, PlayContext::None);
        let old = q.snapshot().context_id;
        suggest(&mut q, &["s0"]);
        q.set_context(items(1), 0, PlayContext::None);
        assert!(q.snapshot().suggested.is_empty());
        assert!(!q.suggest(old, vec![QueueItem::new("s1".into())]));
        assert_eq!(q.advance(false), None);
    }

    #[test]
    fn going_back_to_an_older_track_plays_the_ones_after_it_again() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::None);
        q.enqueue(vec![QueueItem::new("m".into())]);
        suggest(&mut q, &["s0"]);
        for _ in 0..4 {
            q.advance(true); // m, t1, t2, s0
        }
        let ids = |ids: &[&str]| ids.iter().map(|i| TrackId::new(*i)).collect::<Vec<_>>();
        assert_eq!(q.snapshot().history, ids(&["t0", "m", "t1", "t2"]));
        assert_eq!(id(q.back_to(4, &"t0".into())), Some("t0".into()));
        let s = q.snapshot();
        assert!(s.history.is_empty());
        assert_eq!(s.up_next, ids(&["m"]));
        assert_eq!(s.next_in_context, ids(&["t1", "t2"]));
        assert_eq!(s.suggested, ids(&["s0"]));
        q.advance(true); // m
                         // The list on screen was older: the track is found by its ID.
        assert_eq!(id(q.back_to(7, &"t0".into())), Some("t0".into()));
        assert_eq!(q.back_to(1, &"x".into()), None);
        assert_eq!(id(q.current()), Some("t0".into()));
    }

    #[test]
    fn removing_a_track_keeps_wrapped_history_valid() {
        let mut q = q();
        q.set_repeat(RepeatMode::All);
        q.set_context(items(3), 1, PlayContext::None);
        q.advance(true); // t2
        q.advance(true); // t0
        assert!(q.remove(QueueLocation::Context {
            index: 0,
            track_id: "t1".into(),
        }));
        assert_eq!(id(q.previous()), Some("t2".into()));
        q.set_shuffle(ShuffleMode::On);
        assert_eq!(id(q.current()), Some("t2".into()));
        // t1 je uklonjen iz konteksta, ali ostaje u istoriji.
        assert_eq!(id(q.previous()), Some("t1".into()));
        assert_eq!(id(q.advance(true)), Some("t2".into()));
        assert_eq!(id(q.advance(true)), Some("t0".into()));
    }

    fn suggested(n: usize) -> Vec<QueueItem> {
        (0..n)
            .map(|i| QueueItem::new(TrackId::new(format!("s{i}"))))
            .collect()
    }

    fn smart(n: usize) -> Queue {
        let mut q = q();
        q.set_shuffle(ShuffleMode::Smart);
        q.set_context(items(n), 0, PlayContext::SavedTracks);
        q
    }

    fn is_suggested(id: &TrackId) -> bool {
        id.as_str().starts_with('s')
    }

    #[test]
    fn suggested_songs_are_spread_and_marked() {
        let mut q = smart(41);
        let next = id(q.peek_next());
        assert!(q.mix_in(suggested(5)));
        assert_eq!(id(q.peek_next()), next, "the next song may be handed over");
        let s = q.snapshot();
        assert_eq!(
            s.mixed_in,
            suggested(5).into_iter().map(|i| i.id).collect::<Vec<_>>()
        );
        assert_eq!(s.next_in_context.len(), 45);
        let places: Vec<_> = (0..45)
            .filter(|&p| is_suggested(&s.next_in_context[p]))
            .collect();
        assert!(MIX_GAP.contains(&places[0]));
        assert!(places
            .windows(2)
            .all(|w| MIX_GAP.contains(&(w[1] - w[0] - 1))));

        // More of them go after the earlier ones, without repeating any.
        assert!(q.mix_in(suggested(8)));
        let s = q.snapshot();
        assert_eq!(s.mixed_in.len(), 8);
        assert_eq!(
            (0..45)
                .filter(|&p| is_suggested(&s.next_in_context[p]))
                .take(5)
                .collect::<Vec<_>>(),
            places
        );
    }

    #[test]
    fn going_back_past_a_repeat_works_after_songs_were_mixed_in() {
        let mut q = smart(12);
        q.set_repeat(RepeatMode::All);
        let list = q.snapshot().next_in_context;
        for _ in 0..12 {
            q.advance(true);
        }
        // At the first song again; the ones before it stand at the end of the list.
        let first = id(q.current());
        assert!(q.mix_in(suggested(2)));
        assert_eq!(id(q.previous()), list.last().map(ToString::to_string));
        assert_eq!(id(q.advance(true)), first);
    }

    #[test]
    fn late_or_unwanted_suggestions_change_nothing() {
        let mut q = smart(10);
        assert!(!q.mix_in(items(10)), "in the list");
        q.set_shuffle(ShuffleMode::On);
        assert!(!q.mix_in(suggested(3)));
        let mut q = smart(2);
        assert!(!q.mix_in(suggested(3)), "no room");
    }

    #[test]
    fn plain_shuffle_keeps_the_order_without_suggested_songs() {
        for steps in 0..12 {
            let mut q = smart(20);
            q.mix_in(suggested(6));
            for _ in 0..steps {
                q.advance(true);
            }
            let playing = id(q.current());
            let mut expected = q.snapshot().next_in_context;
            expected.retain(|t| !is_suggested(t));
            q.set_shuffle(ShuffleMode::On);
            assert_eq!(id(q.current()), playing);
            assert_eq!(q.snapshot().next_in_context, expected, "after {steps}");
            assert_eq!(id(q.advance(true)), Some(expected[0].to_string()));
        }
    }

    #[test]
    fn turning_shuffle_off_on_a_suggested_song_goes_on_in_the_list() {
        let mut q = smart(20);
        q.mix_in(suggested(6));
        let mut last = q.current().unwrap().id.clone();
        while !is_suggested(&q.advance(true).unwrap().id) {
            last = q.current().unwrap().id.clone();
        }
        let playing = id(q.current());
        q.set_shuffle(ShuffleMode::Off);
        assert_eq!(id(q.current()), playing);
        let n: usize = last.as_str()[1..].parse().unwrap();
        let rest: Vec<_> = items(20).into_iter().skip(n + 1).map(|i| i.id).collect();
        assert_eq!(q.snapshot().next_in_context, rest);
        assert_eq!(id(q.previous()), Some(last.to_string()));
    }

    #[test]
    fn a_kept_song_stays_and_a_removed_one_does_not() {
        let mut q = smart(20);
        q.mix_in(suggested(3));
        let index = q
            .snapshot()
            .next_in_context
            .iter()
            .position(|t| t.as_str() == "s1")
            .unwrap();
        assert!(q.remove(QueueLocation::Context {
            index,
            track_id: "s1".into(),
        }));
        assert!(q.keep_mixed_in(&"s0".into()));
        assert!(!q.keep_mixed_in(&"s0".into()));
        assert_eq!(q.snapshot().mixed_in, vec![TrackId::new("s2")]);
        q.set_shuffle(ShuffleMode::Off);
        let next = q.snapshot().next_in_context;
        assert_eq!(next.iter().filter(|t| is_suggested(t)).count(), 1);
        assert_eq!(next.last(), Some(&TrackId::new("s0")));
    }

    #[test]
    fn following_another_device_keeps_what_it_did_not_get() {
        let mut q = q();
        q.set_context(items(3), 0, PlayContext::None);
        q.enqueue([QueueItem::new("x".into()), QueueItem::new("y".into())]);
        let next = q.snapshot().next_in_context;
        assert_eq!(q.follow_to(&next[1]).map(|i| &i.id), Some(&next[1]));
        assert_eq!(q.snapshot().up_next, ["x".into(), "y".into()]);
        // One of ours that it did get.
        assert!(q.follow_to(&"x".into()).is_some());
        assert_eq!(q.snapshot().up_next, ["y".into()]);
        assert!(q.follow_to(&"other".into()).is_none());
        assert_eq!(q.snapshot().up_next, ["y".into()]);
        // The list starts again.
        let first = q.snapshot().history[0].clone();
        assert!(q.follow_to(&first).is_none());
        q.set_repeat(RepeatMode::All);
        assert_eq!(q.follow_to(&first).map(|i| &i.id), Some(&first));
        assert_eq!(q.snapshot().up_next, ["y".into()]);
    }

    #[test]
    fn leaving_smart_shuffle_after_the_list_ended_goes_on_with_similar_songs() {
        let mut q = smart(5);
        q.mix_in(suggested(1));
        let list = q.snapshot().context_id;
        q.suggest(
            list,
            vec![QueueItem::new("x0".into()), QueueItem::new("x1".into())],
        );
        while id(q.advance(true)) != Some("x0".into()) {}
        q.set_shuffle(ShuffleMode::On);
        assert_eq!(id(q.current()), Some("x0".into()));
        assert_eq!(q.snapshot().suggested, vec![TrackId::new("x1")]);
        assert!(id(q.previous()).is_some());
        assert_eq!(id(q.advance(true)), Some("x0".into()));
    }

    fn names(list: &[TrackId]) -> Vec<&str> {
        list.iter().map(|t| t.as_str()).collect()
    }

    fn slot(section: QueueSection, index: usize) -> QueueSlot {
        QueueSlot { section, index }
    }

    fn in_context(index: usize, track: &str) -> QueueLocation {
        QueueLocation::Context {
            index,
            track_id: track.into(),
        }
    }

    fn by_hand(index: usize, track: &str) -> QueueLocation {
        QueueLocation::Manual {
            index,
            track_id: track.into(),
        }
    }

    #[test]
    fn songs_move_within_their_list() {
        let mut q = q();
        q.set_context(items(5), 0, PlayContext::None);
        assert!(q.move_to(in_context(2, "t3"), slot(QueueSection::Context, 0)));
        assert_eq!(
            names(&q.snapshot().next_in_context),
            ["t3", "t1", "t2", "t4"]
        );
        assert!(q.move_to(in_context(0, "t3"), slot(QueueSection::Context, 99)));
        assert_eq!(
            names(&q.snapshot().next_in_context),
            ["t1", "t2", "t4", "t3"]
        );
        q.enqueue(["a", "b", "c"].map(|t| QueueItem::new(t.into())));
        assert!(q.move_to(by_hand(0, "a"), slot(QueueSection::Manual, 1)));
        assert_eq!(names(&q.snapshot().up_next), ["b", "a", "c"]);
        assert_eq!(id(q.advance(false)), Some("b".into()));
        // Shuffle on and off: the list itself did not change.
        q.set_shuffle(ShuffleMode::On);
        q.set_shuffle(ShuffleMode::Off);
        assert_eq!(
            names(&q.snapshot().next_in_context),
            ["t1", "t2", "t3", "t4"]
        );
    }

    #[test]
    fn songs_move_from_one_list_to_another() {
        let mut q = q();
        q.set_context(items(4), 0, PlayContext::None);
        q.enqueue([QueueItem::new("m".into())]);
        suggest(&mut q, &["s"]);
        assert!(q.move_to(in_context(1, "t2"), slot(QueueSection::Manual, 0)));
        assert!(q.move_to(by_hand(1, "m"), slot(QueueSection::Context, 1)));
        let from = QueueLocation::Suggested {
            index: 0,
            track_id: "s".into(),
        };
        assert!(q.move_to(from, slot(QueueSection::Context, 0)));
        let s = q.snapshot();
        assert_eq!(names(&s.up_next), ["t2"]);
        assert_eq!(names(&s.next_in_context), ["s", "t1", "m", "t3"]);
        assert!(s.suggested.is_empty());
        assert!(q.move_to(in_context(3, "t3"), slot(QueueSection::Suggested, 0)));
        for next in ["t2", "s", "t1", "m", "t3"] {
            assert_eq!(id(q.advance(false)), Some(next.into()));
        }
        assert_eq!(q.advance(false), None);
    }

    #[test]
    fn a_stale_or_pointless_move_changes_nothing() {
        let mut q = q();
        q.set_context(items(4), 0, PlayContext::None);
        q.enqueue([QueueItem::new("m".into())]);
        let before = q.snapshot();
        let top = slot(QueueSection::Manual, 0);
        assert!(!q.move_to(in_context(1, "t3"), top));
        assert!(!q.move_to(in_context(1, "t3"), slot(QueueSection::Context, 0)));
        assert!(!q.move_to(in_context(9, "t3"), top));
        assert!(!q.move_to(by_hand(0, "m"), top));
        assert_eq!(q.snapshot(), before);
    }

    #[test]
    fn going_back_still_works_after_a_move_in_a_repeated_list() {
        let mut q = q();
        q.set_context(items(4), 2, PlayContext::None);
        q.set_repeat(RepeatMode::All);
        q.advance(false); // t3
        q.advance(false); // t0; the history is t2, t3
        assert!(q.move_to(in_context(2, "t3"), slot(QueueSection::Context, 0)));
        assert_eq!(id(q.previous()), Some("t3".into()));
        assert_eq!(names(&q.snapshot().next_in_context), ["t1", "t2"]);
        assert_eq!(id(q.previous()), Some("t2".into()));
        assert!(q.snapshot().next_in_context.is_empty());
    }

    #[test]
    fn a_suggested_song_moved_by_hand_is_no_longer_suggested() {
        let mut q = smart(20);
        q.mix_in(suggested(1));
        let next = q.snapshot().next_in_context;
        let index = next.iter().position(is_suggested).unwrap();
        assert!(q.move_to(in_context(index, "s0"), slot(QueueSection::Context, 0)));
        assert_eq!(names(&q.snapshot().mixed_in), ["s0"], "still in the list");
        assert!(q.move_to(in_context(0, "s0"), slot(QueueSection::Manual, 0)));
        assert!(q.snapshot().mixed_in.is_empty());
        assert_eq!(id(q.advance(false)), Some("s0".into()));
        assert!(q.snapshot().mixed_in.is_empty());
    }
}
