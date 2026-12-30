import Foundation

// Compiled into the test executable only. Run with scripts/build-browser.sh --test.
func checkBrowserRules() {
    func destination(_ value: String) -> String? {
        Address.parse(value, search: .duckDuckGo)?.absoluteString
    }
    precondition(destination("weather") == "https://duckduckgo.com/?q=weather")
    precondition(destination("0.0.0.0:5173") == "http://0.0.0.0:5173")
    precondition(destination("//example.org/docs") == "https://example.org/docs")
    precondition(Search.validTemplate("https://search.example/find?q=%s"))
    precondition(!Search.validTemplate("https://%s.example/"))
    precondition(!Search.validTemplate("https://user:%s@host/"))
    precondition(Address.parse("a&b", search: .custom, custom: "https://search.example/?q=%s")?.absoluteString
                 == "https://search.example/?q=a%26b")
    precondition(destination("localhost:5173/path") == "http://localhost:5173/path")
    precondition(destination("127.0.0.1:3000") == "http://127.0.0.1:3000")
    precondition(destination("[::1]:8000/") == "http://[::1]:8000/")
    precondition(destination("example.org") == "https://example.org")
    precondition(destination("localhost.evil.org") == "https://localhost.evil.org")
    precondition(destination("a local question") == "https://duckduckgo.com/?q=a%20local%20question")
    for value in [
        "", "http://", "localhost:70000", "file:///etc/hosts", "javascript:alert(1)",
        "data:text/plain,x", "mailto:you@example.com", "https://safe.example@bad.example/",
        "https://alice:pass@localhost:4040", "https://host\\evil", "http://host/\nsteal"
    ] {
        precondition(destination(value) == nil, "Unexpected navigation for \(value)")
    }
    let url = URL(string: "http://localhost:3000/login?token=a#secret")!
    precondition(Address.shareable(url) == "http://localhost:3000/login")
    precondition(Address.shareable(URL(string: "file:///etc/passwd")) == nil)
    precondition(Address.shareable(URL(string: "https://user:secret@localhost/")) == nil)
}

func checkBrowserPipe() throws {
    let decoder = JSONDecoder()
    let json = #"{"kind":"open","thread":"abc","title":"Homepage","url":"localhost:8080"}"#
    guard case let .open(thread, title, url, nil) = try decoder.decode(Request.self, from: Data(json.utf8)) else {
        preconditionFailure("The helper did not decode Globe’s open request.")
    }
    precondition(thread == "abc" && title == "Homepage" && url == "localhost:8080")
    let forbidden = #"{"kind":"evaluate","thread":"abc","script":"alert(1)"}"#
    precondition((try? decoder.decode(Request.self, from: Data(forbidden.utf8))) == nil)
    let png = Data([137, 80, 78, 71, 13, 10, 26, 10])
    let bytes = try Attachment(thread: thread, text: "picked", png: png).frame()
    let length = bytes.prefix(4).reduce(0) { ($0 << 8) | Int($1) }
    let header = try JSONSerialization.jsonObject(with: bytes.dropFirst(4).prefix(length)) as! [String: Any]
    precondition(header["kind"] as? String == "attach")
    precondition(header["length"] as? Int == png.count)
    precondition(header["thread"] as? String == thread)
    precondition(header["text"] as? String == "picked")
    precondition(bytes.dropFirst(4 + length) == png)
    precondition((try? Attachment(thread: thread, text: "", png: Data()).frame()) == nil)
    precondition((try? Attachment(thread: thread, text: String(repeating: "x", count: 16385), png: png).frame()) == nil)
}
