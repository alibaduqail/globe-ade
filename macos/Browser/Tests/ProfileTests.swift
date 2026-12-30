import WebKit

@MainActor
func checkProfileIsolation() throws {
    let temporary = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: temporary) }
    let memory = Profiles(directory: nil)
    let profile = memory.settings.profiles[0]
    let tab = memory.store(for: profile)
    precondition(!tab.isPersistent && tab === memory.store(for: profile))
    precondition(tab !== memory.store(for: nil) && memory.store(for: nil) !== memory.store(for: nil))
    let saved = Profiles(directory: temporary)
    let secondary = Profile("QA")
    saved.configure {
        $0.profiles.append(secondary)
        $0.zoom = 120
        $0.viewport = .phone
        $0.rotated = true
    }
    saved.makeDefault(secondary)
    let restored = Profiles(directory: temporary)
    precondition(!restored.persistenceError && restored.settings.profiles.first == secondary)
    precondition(restored.settings.zoom == 120)
    precondition(restored.settings.viewport.size(in: restored.settings) == CGSize(width: 844, height: 390))
    restored.configure { $0.width = -1 }
    precondition(restored.settings.width == 1280)

    guard #available(macOS 14.0, *) else { return }
    let original = restored.settings.profiles[1]
    precondition(restored.saveProfile(original, name: "Changed") == nil)
    precondition(restored.saveProfile(nil, name: "qa") == nil)
    precondition(restored.saveProfile(secondary, name: " Default ") == nil)
    precondition(restored.saveProfile(secondary, name: "Bad\nName") == nil)
    guard let named = restored.saveProfile(secondary, name: "  Testing  "),
          named.id == secondary.id, named.name == "Testing",
          Profiles(directory: temporary).settings.profiles.first == named else {
        BrowserTests.fail("Renaming the default profile changed its identity or lost the saved choice.")
    }
    guard let working = memory.saveProfile(nil, name: "Work") else {
        BrowserTests.fail("Could not add a named test profile.")
    }
    memory.makeDefault(working)
    let browser = BrowserWindow(thread: "profiles", title: "Profiles", profiles: memory)
    guard let active = browser.selected, active.profile == working,
          let renamed = memory.saveProfile(working, name: "Work pages"), active.profile == renamed,
          active.web.configuration.websiteDataStore === memory.store(for: renamed),
          memory.store(for: renamed) !== memory.store(for: profile) else {
        BrowserTests.fail("An open tab lost its profile or website data during a rename.")
    }
    guard let other = memory.saveProfile(nil, name: "Test pages") else {
        BrowserTests.fail("Could not add a second profile.")
    }
    let menu = browser.profilesMenu()
    guard let choose = menu.item(withTitle: "Default Profile")?.submenu?.item(withTitle: other.name),
          let open = menu.item(withTitle: renamed.name), let chooseAction = choose.action,
          let openAction = open.action, NSApp.sendAction(chooseAction, to: choose.target, from: choose),
          memory.settings.profiles.first == other,
          NSApp.sendAction(openAction, to: open.target, from: open), browser.selected?.profile == renamed else {
        BrowserTests.fail("Changing the default retargeted a profile menu action.")
    }
    memory.remove(profile) { if $0 { BrowserTests.fail("The built-in profile can’t be deleted.") } }
    memory.remove(other) { if !$0 { BrowserTests.fail("An unused profile couldn’t be deleted.") } }
    guard memory.settings.profiles.first == profile, memory.profile(other.id) == nil else {
        BrowserTests.fail("Deleting the default didn’t restore the built-in profile.")
    }
    browser.window?.close()
}

@MainActor
func checkSiteData() async {
    guard #available(macOS 14.0, *) else { return }
    let profiles = Profiles(directory: nil)
    let first = profiles.settings.profiles[0]
    guard let second = profiles.saveProfile(nil, name: "Other") else {
        BrowserTests.fail("Could not add an isolated profile for site data.")
    }
    let browser = BrowserWindow(thread: "sites", title: "Sites", profiles: profiles, newTab: false)
    browser.window?.setFrameOrigin(NSPoint(x: -20000, y: -20000))
    browser.window?.orderBack(nil)
    defer { browser.window?.close() }
    for (profile, host) in [(first, "alpha.test"), (first, "beta.test"), (second, "alpha.test")] {
        browser.addTab(profile: profile)
        guard let tab = browser.selected else { BrowserTests.fail("No tab for site data fixture.") }
        await withCheckedContinuation { continuation in
            browser.testLoaded = { _ in
                browser.testLoaded = nil
                continuation.resume()
            }
            let request = URLRequest(url: URL(string: "https://\(host)/")!)
            tab.web.loadSimulatedRequest(request, responseHTML: #"<meta http-equiv="Content-Security-Policy" content="default-src 'none'">"#)
        }
        let wrote = await withCheckedContinuation { continuation in
            tab.web.isolated("localStorage.setItem('marker', 'test'); return {ok: localStorage.length > 0};") {
                continuation.resume(returning: $0?["ok"] as? Bool == true)
            }
        }
        guard wrote else { BrowserTests.fail("Couldn’t seed isolated WebKit site data.") }
    }
    let sites = await profiles.sites(in: first)
    var observer: NSObjectProtocol?
    let shown: [String] = await withCheckedContinuation { continuation in
        guard let window = browser.window, let group = browser.profilesMenu().item(withTitle: "Site Data…")?.submenu,
              let item = group.item(withTitle: first.name), let action = item.action else {
            BrowserTests.fail("Site data is unavailable for an inactive profile.")
        }
        observer = NotificationCenter.default.addObserver(forName: NSWindow.willBeginSheetNotification,
                                                          object: window, queue: .main) { _ in
            DispatchQueue.main.async {
                guard let sheet = window.attachedSheet else { BrowserTests.fail("No site data dialog.") }
                func siteList(_ view: NSView) -> [String]? {
                    if let picker = view as? NSPopUpButton { return picker.itemTitles }
                    for child in view.subviews {
                        if let titles = siteList(child) { return titles }
                    }
                    return nil
                }
                let titles = sheet.contentView.flatMap(siteList) ?? []
                window.endSheet(sheet, returnCode: .alertFirstButtonReturn)
                continuation.resume(returning: titles)
            }
        }
        if !NSApp.sendAction(action, to: item.target, from: item) {
            BrowserTests.fail("Couldn’t open site data from the profile menu.")
        }
    }
    if let observer { NotificationCenter.default.removeObserver(observer) }
    guard sites == ["alpha.test", "beta.test"],
          shown == sites, await profiles.sites(in: first) == sites,
          await profiles.clear(.site("alpha.test"), in: first),
          await profiles.sites(in: first) == ["beta.test"],
          await profiles.sites(in: second) == ["alpha.test"] else {
        BrowserTests.fail("Clearing one site changed an unrelated site or profile. Initial sites \(sites).")
    }
    guard await profiles.clear(.all, in: first), await profiles.sites(in: first).isEmpty,
          await profiles.sites(in: second) == ["alpha.test"] else {
        BrowserTests.fail("Clearing all sites crossed the profile boundary.")
    }
    guard profiles.saveProfile(second, name: "Renamed") != nil,
          await !profiles.clear(.all, in: second) else {
        BrowserTests.fail("A stale confirmation was allowed to clear the renamed profile.")
    }
}
