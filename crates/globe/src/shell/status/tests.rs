use super::{Mark, Tally, age};

#[test]
fn a_space_says_what_is_most_urgent_and_counts_the_rest() {
    let tally = |marks: &[(Mark, usize)]| {
        let mut tally = Tally::default();
        for (mark, count) in marks {
            tally.0[*mark as usize] = *count;
        }
        tally
    };
    let busy = tally(&[
        (Mark::Running, 3),
        (Mark::Done, 1),
        (Mark::Failed, 1),
        (Mark::Waiting, 2),
    ]);
    assert_eq!(busy.first(), Some(Mark::Waiting));
    assert_eq!(busy.words(), "2 need you, 1 failed, 1 finished, 3 running");
    // Something nearly always runs, so it must not hide what ended.
    let ended = tally(&[(Mark::Running, 1), (Mark::Done, 1)]);
    assert_eq!(ended.first(), Some(Mark::Done));
    let failed = tally(&[(Mark::Done, 4), (Mark::Failed, 1), (Mark::Running, 1)]);
    assert_eq!(failed.first(), Some(Mark::Failed));
    assert_eq!(tally(&[(Mark::Waiting, 1)]).words(), "1 needs you");
    assert_eq!(Tally::default().first(), None);
}

#[test]
fn an_age_is_a_few_words() {
    const HOUR: u64 = 60 * 60 * 1000;
    let now = 1_000 * 24 * HOUR;
    for (hours, words) in [
        (0, "In the last hour"),
        (1, "1 hour ago"),
        (23, "23 hours ago"),
        (24, "1 day ago"),
        (3 * 24, "3 days ago"),
        (9 * 24, "1 week ago"),
        (59 * 24, "8 weeks ago"),
        (100 * 24, "3 months ago"),
        (400 * 24, "1 year ago"),
    ] {
        assert_eq!(age(now - hours * HOUR, now).as_deref(), Some(words));
    }
    // A clock that was set back, and a thread that was never used.
    assert_eq!(age(now + HOUR, now).as_deref(), Some("In the last hour"));
    assert_eq!(age(0, now), None);
}
