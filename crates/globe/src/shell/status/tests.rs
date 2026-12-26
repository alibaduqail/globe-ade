use super::{Mark, Tally, age, ends};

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

/// The sidebar shows about 24 letters of a title.
#[test]
fn titles_that_begin_the_same_show_how_they_end() {
    let ends = |titles: &[&'static str]| {
        let mut ends = ends(titles.iter().copied());
        ends.sort_unstable();
        ends
    };
    let first = "Fix the Saturday closing time in hours";
    let second = "Fix the Saturday closing time in hours and put it in style";
    let third = "Fix the Saturday closing time in hours (2)";
    assert_eq!(
        ends(&[first, second, third, "Fix the oven"]),
        [
            (third, "(2)".to_owned()),
            (second, "… and put it in style".to_owned()),
        ]
    );
    let (hours, house) = (
        "Rewrite the page about the hours",
        "Rewrite the page about the house",
    );
    assert_eq!(
        ends(&[hours, house]),
        [(hours, "… hours".to_owned()), (house, "… house".to_owned())]
    );
    let hour = "Set the page of each opening hour";
    let hours = "Set the page of each opening hours";
    let hourly = "Set the page of each opening hourly pay";
    assert_eq!(
        ends(&[hours, hourly, hour]),
        [
            (hour, "… hour".to_owned()),
            (hourly, "… hourly pay".to_owned()),
            (hours, "… hours".to_owned()),
        ]
    );
    assert_eq!(ends(&[first]), []);
    assert_eq!(ends(&["Short", "Shorter"]), []);
}
