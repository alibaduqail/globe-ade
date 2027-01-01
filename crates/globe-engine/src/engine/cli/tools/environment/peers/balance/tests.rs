use super::*;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

fn host(name: &'static str, preference: Preference, load: Load) -> Candidate<&'static str> {
    Candidate {
        host: name,
        label: name.to_uppercase(),
        bound: true,
        granted: true,
        supported: true,
        health: Health::Ready,
        load,
        preference,
    }
}

fn order(plan: &Plan<&'static str>) -> Vec<&'static str> {
    plan.rows().iter().map(|row| row.host).collect()
}

#[test]
fn preference_comes_before_load_and_a_tie_keeps_a_fixed_order() {
    let plan = Plan::new([
        host("studio", Preference::Normal, Load::Running(0)),
        host("office", Preference::Prefer, Load::Running(3)),
        host("attic", Preference::Normal, Load::Running(0)),
        host("spare", Preference::Last, Load::Running(0)),
        host("laptop", Preference::Normal, Load::Unknown),
    ]);
    assert_eq!(
        order(&plan),
        ["office", "attic", "studio", "laptop", "spare"]
    );
    assert_eq!(plan.selected().map(|row| row.host), Some("office"));
    assert_eq!(plan.reason(), Some("It is set to Prefer."));
    assert_eq!(plan.rows()[0].status(), "3 running · Prefer");
    assert_eq!(plan.rows()[3].status(), "Load unknown · Normal");
}

#[test]
fn the_order_of_the_input_never_changes_the_choice() {
    let hosts = || {
        [
            host("b", Preference::Normal, Load::Running(1)),
            host("a", Preference::Normal, Load::Running(1)),
            host("c", Preference::Normal, Load::Running(0)),
        ]
    };
    let forward = Plan::new(hosts());
    let mut reversed = hosts();
    reversed.reverse();
    let reversed = Plan::new(reversed);
    assert_eq!(order(&forward), ["c", "a", "b"]);
    assert_eq!(order(&forward), order(&reversed));
    assert_eq!(forward.reason(), Some("It has the fewest running threads."));
    let tied = Plan::new([
        host("b", Preference::Normal, Load::Running(1)),
        host("a", Preference::Normal, Load::Running(1)),
    ]);
    assert_eq!(tied.selected().map(|row| row.host), Some("a"));
    assert_eq!(
        tied.reason(),
        Some("It ties with the next one, and the order is fixed.")
    );
}

#[test]
fn hosts_that_cannot_take_the_thread_are_listed_with_a_reason_and_never_chosen() {
    let mut never = host("never", Preference::Never, Load::Running(0));
    never.health = Health::Unreachable;
    let mut unbound = host("unbound", Preference::Prefer, Load::Running(0));
    unbound.bound = false;
    let mut ungranted = host("ungranted", Preference::Prefer, Load::Running(0));
    ungranted.granted = false;
    let mut checking = host("checking", Preference::Prefer, Load::Unknown);
    checking.health = Health::Checking;
    let mut gone = host("gone", Preference::Prefer, Load::Running(0));
    gone.health = Health::Unreachable;
    let mut expired = host("expired", Preference::Prefer, Load::Running(0));
    expired.health = Health::Expired;
    let mut unsupported = host("unsupported", Preference::Prefer, Load::Running(0));
    unsupported.supported = false;
    let mut neither = host("neither", Preference::Prefer, Load::Running(0));
    neither.bound = false;
    neither.granted = false;
    let plan = Plan::new([
        never,
        unbound,
        ungranted,
        checking,
        gone,
        expired,
        unsupported,
        neither,
    ]);
    assert!(plan.selected().is_none());
    assert!(plan.reason().is_none());
    assert_eq!(plan.eligible().count(), 0);
    let status = |name| {
        plan.rows()
            .iter()
            .find(|row| row.host == name)
            .unwrap()
            .status()
    };
    assert_eq!(status("never"), "Never chosen automatically");
    assert_eq!(status("unbound"), "Not bound to this project");
    assert_eq!(status("ungranted"), "No permission to start threads there");
    assert_eq!(status("unsupported"), "Does not support this handoff");
    assert_eq!(status("neither"), "No permission to start threads there");
    assert_eq!(status("checking"), "Checking");
    assert_eq!(status("gone"), "Unreachable");
    assert_eq!(status("expired"), "Link expired");

    let ready = host("ready", Preference::Last, Load::Running(9));
    let mut busy = host("busy", Preference::Normal, Load::Running(0));
    busy.health = Health::Unreachable;
    let plan = Plan::new([busy, ready]);
    assert_eq!(order(&plan), ["ready", "busy"]);
    assert_eq!(
        plan.reason(),
        Some("It is the only computer that can take it.")
    );
}

#[test]
fn last_resort_is_chosen_only_when_no_other_host_can_take_it() {
    let plan = Plan::new([
        host("spare", Preference::Last, Load::Running(0)),
        host("busy", Preference::Normal, Load::Running(12)),
    ]);
    assert_eq!(plan.selected().map(|row| row.host), Some("busy"));
    assert_eq!(plan.reason(), Some("The others are set to Last resort."));
}

fn profile() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("profile");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    (dir, root)
}

fn member(device: &str, space: &str) -> Member {
    Member {
        device: device.into(),
        space: space.into(),
        label: format!("{device} · {space}"),
    }
}

#[test]
fn settings_start_off_and_read_back_what_was_saved_privately() {
    let (_dir, root) = profile();
    let mut settings = Settings::read(&root).unwrap();
    assert_eq!(settings, Settings::default());
    assert!(!settings.enabled);
    assert_eq!(settings.computer("studio"), Preference::Normal);

    settings.enabled = true;
    settings.set_computer("studio", Preference::Prefer);
    settings.set_computer("attic", Preference::Never);
    settings.set_computer("attic", Preference::Normal);
    settings
        .environments
        .insert("orbit-env".into(), Preference::Last);
    assert!(settings.bind(member("office", "space-1"), None));
    let group = settings.groups[0].id.clone();
    assert!(settings.bind(member("studio", "space-9"), Some(&group)));
    settings.save(&root, &Settings::default()).unwrap();
    assert!(
        Settings::default()
            .save(&root, &Settings::default())
            .is_err()
    );

    let file = root.join(FILE);
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let read = Settings::read(&root).unwrap();
    assert_eq!(read, settings);
    assert_eq!(read.computer("studio"), Preference::Prefer);
    assert!(!read.computers.contains_key("attic"));
    assert_eq!(read.environment("orbit-env"), Preference::Last);
    assert_eq!(
        read.group("studio", "space-9").map(|g| g.members.len()),
        Some(2)
    );
    assert!(read.group("studio", "space-1").is_none());
}

#[test]
fn a_damaged_or_foreign_file_is_refused_and_left_alone() {
    let (_dir, root) = profile();
    let file = root.join(FILE);
    let write = |text: &str| {
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    };
    for damaged in [
        "{\"enabled\":true",
        "{\"enabled\":true,\"future\":1}",
        "{\"computers\":{\"\":\"prefer\"}}",
        "{\"computers\":{\"studio\":\"sometimes\"}}",
        "{\"groups\":[{\"id\":\"g\",\"members\":[]}]}",
        "{\"groups\":[{\"id\":\"g\",\"members\":[{\"device\":\"a\",\"space\":\"s\",\"label\":\"\"},{\"device\":\"a\",\"space\":\"t\",\"label\":\"\"}]}]}",
        "{\"groups\":[{\"id\":\"g\",\"members\":[{\"device\":\"a\",\"space\":\"s\",\"label\":\"\"}]},{\"id\":\"h\",\"members\":[{\"device\":\"a\",\"space\":\"s\",\"label\":\"\"}]}]}",
    ] {
        write(damaged);
        assert!(Settings::read(&root).is_err(), "{damaged}");
        assert!(
            Settings::default()
                .save(&root, &Settings::default())
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), damaged);
    }
    write("{\"enabled\":true}");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Settings::read(&root).is_err());
}

#[test]
fn a_space_joins_one_group_and_a_group_holds_one_space_per_computer() {
    let mut settings = Settings::default();
    assert!(settings.bind(member("office", "space-1"), None));
    let group = settings.groups[0].id.clone();
    assert!(!settings.bind(member("office", "space-1"), None));
    assert!(!settings.bind(member("office", "space-2"), Some(&group)));
    assert!(!settings.bind(member("studio", "space-9"), Some("missing")));
    assert!(!settings.bind(member("", "space-9"), Some(&group)));
    assert!(settings.bind(member("studio", "space-9"), Some(&group)));
    assert!(settings.bind(member("office", "space-2"), None));
    assert_eq!(settings.groups.len(), 2);

    settings.unbind("office", "space-1");
    assert_eq!(
        settings.group("studio", "space-9").unwrap().members,
        [member("studio", "space-9")]
    );
    settings.unbind("studio", "space-9");
    assert_eq!(settings.groups.len(), 1);
    assert!(settings.group("office", "space-2").is_some());
}
