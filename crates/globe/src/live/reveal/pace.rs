//! Decides when each word of a streaming reply shows. Text arrives in uneven chunks, and words
//! leave at an even pace that rises with the number of words that wait.
use std::{
    collections::VecDeque,
    ops::Range,
    time::{Duration, Instant},
};

/// How long the start of a word takes to sharpen.
pub(super) const SHARPEN: Duration = Duration::from_millis(530);
/// The longest a word takes to get going from its first letter to its last.
pub(super) const SWEEP: Duration = Duration::from_millis(70);
/// How long before it starts a word gets its time, so that a file can fly to it.
pub(super) const NOTICE: Duration = Duration::from_millis(210);
/// How long the last word waits for more letters.
const PARTIAL: Duration = Duration::from_millis(200);

/// The most words that wait for their time or are not sharp yet, which is about a third of a
/// screen. When more arrive, the first ones show at once.
const CROWD: usize = 120;
/// The same for text with few words in each line, such as code, short points and
/// tables.
const LINES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Timing {
    /// When the word got its time.
    pub noticed: Instant,
    pub start: Instant,
    /// When the next word may start.
    pub end: Instant,
}

impl Timing {
    /// When the letters `across` the word, from 0 to 1, start to show.
    pub fn at(&self, across: f32) -> Instant {
        self.start + (self.end - self.start).min(SWEEP).mul_f32(across)
    }
}

#[derive(Debug)]
pub(super) struct Word {
    pub id: u64,
    /// Its bytes in the reply.
    pub range: Range<usize>,
    /// Where the space before it begins.
    pub lead: usize,
    pub text: String,
    /// Whether it belongs to a table, which shows at once.
    pub plain: bool,
    /// Whether it is the first of its line.
    first: bool,
    complete: bool,
    ready: Instant,
    pub timing: Option<Timing>,
}

/// The words of one reply that are not on screen yet, or not sharp.
#[derive(Default)]
pub(super) struct Pace {
    words: VecDeque<Word>,
    next_id: u64,
    read: usize,
    /// No word starts before this.
    free: Option<Instant>,
    /// Where the word being read, or the space before it, begins.
    lead: usize,
    in_code: bool,
    line: Line,
    /// Whether a line has started that has no word yet.
    fresh: bool,
    /// The marks at the start of the line that could open or close a code block.
    marks: usize,
    fenced: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Line {
    #[default]
    Start,
    /// So far it has only backticks or tildes.
    Marks,
    Text,
    /// A row of a table.
    Plain,
}

impl Pace {
    /// The words get ids from `first`. None of them starts before `after`.
    pub fn new(first: u64, after: Option<Instant>) -> Self {
        Self {
            next_id: first,
            free: after,
            ..Self::default()
        }
    }

    /// Reads what `text`, the whole reply so far, has gained.
    pub fn extend(&mut self, text: &str, now: Instant) {
        for (offset, c) in text.get(self.read..).unwrap_or_default().char_indices() {
            let at = self.read + offset;
            if c.is_whitespace() {
                self.complete(now);
                if c == '\n' {
                    (self.line, self.in_code) = (Line::Start, false);
                    self.fresh = true;
                }
                continue;
            }
            if self.line == Line::Start {
                self.marks = 0;
                self.line = match c {
                    '`' | '~' => Line::Marks,
                    '|' if !self.fenced => Line::Plain,
                    _ => Line::Text,
                };
            }
            if self.line == Line::Marks {
                if matches!(c, '`' | '~') {
                    self.marks += 1;
                    self.fenced ^= self.marks == 3;
                } else {
                    self.line = Line::Text;
                }
            }
            // Inline code is a word of its own, because it can name a file.
            if c == '`' && !self.in_code {
                self.complete(now);
            }
            self.push(at, c, now);
            if c == '`' {
                if self.in_code {
                    self.complete(now);
                }
                self.in_code = !self.in_code;
            }
        }
        self.read = text.len();
    }

    fn push(&mut self, at: usize, c: char, now: Instant) {
        // Letters that come after their word has a time make a word of their own.
        let open = self.words.back_mut();
        if let Some(word) = open.filter(|word| !word.complete && word.timing.is_none()) {
            word.text.push(c);
            word.range.end = at + c.len_utf8();
        } else {
            self.complete(now);
            // A hidden chat can keep taking text without advancing a frame.
            if self.words.len() == CROWD {
                self.words.pop_front();
            }
            let first = std::mem::take(&mut self.fresh);
            self.words.push_back(Word {
                id: self.next_id,
                range: at..at + c.len_utf8(),
                lead: self.lead,
                text: c.into(),
                plain: self.line == Line::Plain,
                first,
                complete: false,
                ready: now + PARTIAL,
                timing: None,
            });
            if first {
                let lines = self.words.iter().enumerate().rev();
                let mut lines = lines.filter(|(_, word)| word.first);
                if let Some((at, _)) = lines.nth(LINES - 1) {
                    self.words.drain(..at);
                }
            }
            self.next_id += 1;
        }
        self.lead = at + c.len_utf8();
    }

    fn complete(&mut self, now: Instant) {
        if let Some(word) = self.words.back_mut()
            && !word.complete
        {
            word.complete = true;
            word.ready = word.ready.min(now);
        }
    }

    /// The reply has ended, so its last word is whole.
    pub fn finish(&mut self, now: Instant) {
        self.complete(now);
    }

    /// Forgets the words that are sharp, gives waiting words their times, and returns the ids of
    /// those.
    pub fn advance(&mut self, now: Instant) -> Range<u64> {
        while let Some(timing) = self.words.front().and_then(|word| word.timing)
            && timing.start + SHARPEN + SWEEP <= now
        {
            self.words.pop_front();
        }
        let first = self.words.partition_point(|word| word.timing.is_some());
        let ids = self.words.get(first).map_or(self.next_id, |word| word.id);
        let mut end = ids;
        for i in first..self.words.len() {
            let word = &self.words[i];
            let start = self.free.map_or(word.ready, |free| free.max(word.ready));
            // More letters can still join a word that is not whole.
            if start > now + NOTICE || !word.complete && word.ready > now {
                break;
            }
            let waiting = self.words.partition_point(|word| word.ready <= start) - i;
            let step = match self.words[i].plain {
                true => Duration::ZERO,
                false => Duration::from_secs_f32(0.19 / (waiting as f32 + 1.5)),
            };
            self.words[i].timing = Some(Timing {
                noticed: now,
                start,
                end: start + step,
            });
            self.free = Some(start + step);
            end += 1;
        }
        ids..end
    }

    /// Shows the words that arrived before `then` as they are.
    pub fn settle(&mut self, then: Instant) {
        let settled = self.words.partition_point(|word| {
            word.ready <= then || !word.complete && word.ready <= then + PARTIAL
        });
        self.words.drain(..settled);
    }

    /// Shows all of `text`, the whole reply so far, as it is.
    pub fn skip(&mut self, text: &str, now: Instant) {
        self.extend(text, now);
        self.words.clear();
    }

    /// The id that the next word gets.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    pub fn words(&self) -> impl Iterator<Item = &Word> {
        self.words.iter()
    }

    /// Whether every word that arrived has a time.
    pub fn is_caught_up(&self) -> bool {
        self.words.back().is_none_or(|word| word.timing.is_some())
    }

    /// When something changes on screen next.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let first = self.words.front()?;
        let start = first.timing.map_or(first.ready, |timing| timing.start);
        Some(start.max(now))
    }
}

#[cfg(test)]
mod tests {
    use super::{CROWD, LINES, NOTICE, Pace, SHARPEN, SWEEP};
    use std::time::{Duration, Instant};

    const FRAME: Duration = Duration::from_millis(8);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Plays chunks at their times in milliseconds. Returns each word with the times at which it
    /// arrived and started.
    fn play(chunks: &[(u64, &str)], after: Option<u64>, until: u64) -> Vec<(String, u64, u64)> {
        let zero = Instant::now();
        let mut pace = Pace::new(0, after.map(|at| zero + ms(at)));
        let (mut text, mut chunks) = (String::new(), chunks.iter().peekable());
        let mut starts: Vec<(String, u64, u64)> = Vec::new();
        let mut arrivals = Vec::new();
        let mut seen = 0;
        for t in (0..until).step_by(FRAME.as_millis() as usize) {
            while let Some((_, chunk)) = chunks.next_if(|(at, _)| *at <= t) {
                text.push_str(chunk);
                pace.extend(&text, zero + ms(t));
            }
            pace.advance(zero + ms(t));
            for word in pace.words() {
                if word.id < seen {
                    continue;
                }
                if word.id as usize == arrivals.len() {
                    arrivals.push(t);
                }
                let Some(timing) = word.timing else { break };
                if timing.start <= zero + ms(t) {
                    starts.push((word.text.clone(), arrivals[word.id as usize], t));
                    seen = word.id + 1;
                }
            }
        }
        starts
    }

    #[test]
    fn words_start_in_order_and_soon_after_they_arrive() {
        let text = "One two three four five six seven eight nine ten. ";
        let chunks: Vec<_> = (0..40).map(|i| (i * 120, text)).collect();
        let starts = play(&chunks, None, 7000);
        assert_eq!(starts.len(), 400);
        let words = text.split_whitespace().cycle();
        for ((word, arrived, start), expected) in starts.iter().zip(words) {
            assert_eq!(word, expected);
            assert!(start - arrived < 450, "{word} waited {}", start - arrived);
        }
        assert!(starts.is_sorted_by_key(|(_, _, start)| *start));
        // Words of one chunk do not all start together.
        let mut first: Vec<_> = starts[..10].iter().map(|(_, _, start)| start).collect();
        first.dedup();
        assert!(first.len() > 5, "{first:?}");
    }

    #[test]
    fn a_burst_catches_up_quickly() {
        let burst = "word ".repeat(CROWD);
        let starts = play(&[(0, &burst)], None, 4000);
        assert_eq!(starts.len(), CROWD);
        assert!(starts.last().unwrap().2 < 1300);
    }

    #[test]
    fn only_the_end_of_a_burst_waits_for_the_first_frame() {
        let now = Instant::now();
        for (chunk, limit) in [("word ", CROWD), ("word\n", LINES)] {
            let mut pace = Pace::new(0, None);
            let mut reply = chunk.repeat(999);
            reply.push_str("las");
            pace.extend(&reply, now);
            reply.push_str("t ");
            pace.extend(&reply, now);
            assert_eq!(pace.words().count(), limit);
            assert_eq!(pace.words().next().unwrap().id, 1000 - limit as u64);
            let last = pace.words().last().unwrap();
            assert_eq!(last.text, "last");
            assert_eq!(&reply[last.range.clone()], "last");
        }
    }

    #[test]
    fn a_reply_that_outruns_its_words_is_not_hidden() {
        let now = Instant::now();
        let (mut pace, mut text) = (Pace::new(0, None), String::new());
        for frame in 0..100 {
            let now = now + FRAME * frame;
            text.push_str(&"word ".repeat(150));
            pace.extend(&text, now);
            pace.advance(now);
            let hidden = |word: &&super::Word| word.timing.is_none_or(|t| t.start > now);
            let hidden: Vec<_> = pace.words().filter(hidden).collect();
            assert!(hidden.len() <= CROWD, "{} in frame {frame}", hidden.len());
            // Only the end of the text still comes.
            let last = pace.next_id() - 1;
            assert_eq!(hidden.last().unwrap().id, last);
        }
    }

    #[test]
    fn a_fast_reply_hides_less_than_half_a_screen() {
        // About three hundred words each second, in lines of four words and of many.
        for (text, most) in [("one two three four\n", LINES * 4), ("word ", CROWD)] {
            let now = Instant::now();
            let (mut pace, mut whole) = (Pace::new(0, None), String::new());
            for frame in 0..400 {
                let now = now + FRAME * frame;
                if text.len() < 8 || frame % 2 == 0 {
                    whole.push_str(&text.repeat(if text.len() < 8 { 3 } else { 1 }));
                }
                pace.extend(&whole, now);
                pace.advance(now);
                // None of these is sharp yet.
                let count = pace.words().count();
                assert!(count <= most, "{count} in frame {frame}");
            }
        }
    }

    #[test]
    fn a_partial_word_waits_for_its_end_or_a_moment() {
        let starts = play(&[(0, "Hel"), (80, "lo there"), (900, "after")], None, 2000);
        let words: Vec<_> = starts.iter().map(|(word, ..)| word.as_str()).collect();
        assert_eq!(words, ["Hello", "there", "after"]);
        assert!((80..100).contains(&starts[0].2), "{starts:?}");
        assert!((270..300).contains(&starts[1].2), "{starts:?}");
        assert!((1100..1120).contains(&starts[2].2), "{starts:?}");
    }

    #[test]
    fn the_last_word_does_not_wait_once_the_reply_ends() {
        let now = Instant::now();
        let mut pace = Pace::new(0, None);
        pace.extend("Done", now);
        pace.finish(now);
        pace.advance(now);
        assert_eq!(pace.words().next().unwrap().timing.unwrap().start, now);
    }

    #[test]
    fn text_is_held_until_the_given_time_and_no_longer() {
        let chunks = [(0, "One two "), (150, "three "), (400, "four ")];
        let starts = play(&chunks, Some(300), 1500);
        assert!((300..310).contains(&starts[0].2), "{starts:?}");
        assert!(starts[3].2 < 600, "{starts:?}");
    }

    #[test]
    fn inline_code_is_a_word_of_its_own() {
        let text = "I moved it (`src/groups.rs`): `cargo test` too. ";
        let starts = play(&[(0, text)], None, 2000);
        let words: Vec<_> = starts.iter().map(|(word, ..)| word.as_str()).collect();
        assert_eq!(
            words,
            [
                "I",
                "moved",
                "it",
                "(",
                "`src/groups.rs`",
                "):",
                "`cargo",
                "test`",
                "too."
            ]
        );
    }

    #[test]
    fn every_byte_that_is_not_space_belongs_to_one_word() {
        let text =
            "**Bold** a🍊b `x`y``z`` - é\n\n```rust\nlet a = `b;\n```\n| t | u |\n<b>x</b>\nend";
        let now = Instant::now();
        // However the text is cut, the words cover it.
        for size in [1, 2, 5, 400] {
            let mut pace = Pace::new(0, None);
            let ends = text.char_indices().map(|(i, _)| i).skip(1).step_by(size);
            for (i, end) in ends.chain([text.len()]).enumerate() {
                pace.extend(&text[..end], now + ms(i as u64 * 40));
            }
            let mut at = 0;
            for word in pace.words() {
                assert_eq!(word.lead, at);
                assert!(text[at..word.range.start].chars().all(char::is_whitespace));
                assert_eq!(word.text, text[word.range.clone()]);
                assert_eq!(
                    word.plain,
                    (text.find("| t").unwrap()..text.find("<b>").unwrap())
                        .contains(&word.range.start)
                );
                at = word.range.end;
            }
            assert_eq!(at, text.len());
        }
    }

    #[test]
    fn finished_words_are_forgotten_and_a_table_takes_no_time() {
        let now = Instant::now();
        let mut pace = Pace::new(0, None);
        pace.extend("| a | b |\n|---|---|\n| c | d |\nend ", now);
        pace.advance(now);
        assert!(pace.is_caught_up());
        assert!(pace.words().all(|word| word.timing.unwrap().start == now));
        assert_eq!(pace.next(now), Some(now));
        pace.advance(now + SHARPEN + SWEEP);
        assert_eq!(pace.words().count(), 0);
        assert_eq!(pace.next(now), None);
    }

    #[test]
    fn code_that_looks_like_a_table_is_still_code() {
        let now = Instant::now();
        let mut pace = Pace::new(0, None);
        pace.extend("```sh\nls\n| tee\n```\n|x|\n", now);
        let plain: Vec<_> = pace.words().filter(|word| word.plain).collect();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].text, "|x|");
    }

    #[test]
    fn a_word_gets_its_time_shortly_before_it_starts() {
        let now = Instant::now();
        let mut pace = Pace::new(0, Some(now + ms(300)));
        pace.extend("One two ", now);
        assert_eq!(pace.advance(now), 0..0);
        assert_eq!(pace.advance(now + ms(300) - NOTICE), 0..1);
        assert_eq!(pace.advance(now + ms(300)), 1..2);
    }

    #[test]
    fn settling_shows_the_words_that_arrived_before() {
        let now = Instant::now();
        let mut pace = Pace::new(0, None);
        pace.extend("One two thr", now);
        pace.extend("One two three four fi", now + ms(400));
        pace.settle(now + ms(200));
        let left: Vec<_> = pace.words().map(|word| word.text.as_str()).collect();
        assert_eq!(left, ["four", "fi"]);
    }
}
