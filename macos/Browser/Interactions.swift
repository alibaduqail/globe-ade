import WebKit

private func reference(_ locator: String?) -> String {
    guard let locator else { return "" }
    return locator.hasPrefix("aria-ref=") ? String(locator.dropFirst(9)) : locator
}

extension WKWebView {
    func act(_ input: BrowserGesture, grant: Grant, finish: @escaping (Reply) -> Void) {
        let ref = reference(input.locator)
        let source = reference(input.source)
        let target = reference(input.target)
        let prefix = grant.id.uuidString + "-"
        guard [ref, source, target].allSatisfy({ $0.isEmpty || $0.hasPrefix(prefix) }) else {
            finish(.error("That reference belongs to an earlier grant. Get a fresh snapshot."))
            return
        }
        let arguments: [String: Any] = [
            "site": grant.site.label, "action": input.action.rawValue, "ref": ref, "source": source, "target": target,
            "x": input.x ?? -1, "y": input.y ?? -1, "text": input.text ?? "", "clear": input.clear ?? false,
            "key": input.key ?? "", "shift": input.modifiers?.contains("Shift") == true,
            "values": input.values ?? [], "dx": input.deltaX ?? 0, "dy": input.deltaY ?? 0
        ]
        isolated(Self.interactionScript, arguments: arguments) { value in
            guard let value, value["ok"] as? Bool == true else {
                finish(.error("The control is unavailable or unsuitable. Get a fresh snapshot."))
                return
            }
            finish(.success(value))
        }
    }

    // Never inject system events or browser shortcuts. Resolve references in the
    // isolated world in which the current snapshot collected them.
    private static let interactionScript = #"""
    if (location.origin !== new URL(site).origin) return null;
    const sensitive = "input[type=password],input[type=file],input[type=hidden],[contenteditable]";
    function eligible(el) {
      if (!el?.isConnected || el.ownerDocument !== document || !el.getClientRects().length ||
          el.closest(sensitive + ",[hidden],[aria-hidden=true],[inert],[aria-disabled=true]") ||
          getComputedStyle(el).visibility !== "visible" || el.matches(":disabled")) return false;
      if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)
        return !/password|one-time-code|cc-/.test(el.autocomplete);
      return true;
    }
    function resolve(id) {
      const el = globalThis.orbitReferences?.get(id);
      return eligible(el) ? el : null;
    }
    function canEdit(el) {
      return !el.readOnly && (el instanceof HTMLTextAreaElement ||
        (el instanceof HTMLInputElement && ["text","search","email","url","tel","number"].includes(el.type)));
    }
    function click(el) {
      const link = el.closest("a[href]");
      if (link && (link.hasAttribute("download") || new URL(link.href).origin !== location.origin)) return false;
      if (el instanceof HTMLLabelElement && el.control && !eligible(el.control)) return false;
      if (typeof el.click !== "function") return false;
      el.scrollIntoView({block:"nearest",inline:"nearest"});
      el.focus({preventScroll:true});
      el.click();
      return true;
    }
    function edit(el, value, from, to) {
      if (!canEdit(el)) return false;
      if (!el.dispatchEvent(new InputEvent("beforeinput", {bubbles:true,cancelable:true,
          inputType:value ? "insertText" : "deleteContentBackward", data:value}))) return false;
      if (el.selectionStart == null) el.value = el.value.slice(0,from) + value + el.value.slice(to);
      else el.setRangeText(value, from, to, "end");
      el.dispatchEvent(new InputEvent("input",{bubbles:true, inputType:value ? "insertText" : "deleteContentBackward", data:value}));
      el.dispatchEvent(new Event("change",{bubbles:true}));
      return true;
    }
    if (action === "drag") {
      const from = resolve(source), to = resolve(target);
      if (!from || !to || from === to) return null;
      const data = new DataTransfer();
      function send(el, name) {
        const box = el.getBoundingClientRect();
        return el.dispatchEvent(new DragEvent(name, {bubbles:true,cancelable:true,dataTransfer:data,
          clientX:box.x+box.width/2, clientY:box.y+box.height/2}));
      }
      if (!send(from,"dragstart")) return null;
      send(to,"dragenter"); send(to,"dragover"); send(to,"drop"); send(from,"dragend");
      return {ok:true};
    }
    const point = x >= 0 && y >= 0;
    const node = ref ? resolve(ref) : point ? document.elementFromPoint(x,y) : document.activeElement;
    if (action === "scroll") {
      const region = ref || point ? node : window;
      if (region !== window && !eligible(region)) return null;
      region.scrollBy({left:dx,top:dy,behavior:"instant"});
      return {ok:true};
    }
    if (!eligible(node)) return null;
    if (action === "click") return {ok:click(node)};
    if (action === "hover") {
      node.scrollIntoView({block:"nearest",inline:"nearest"});
      const box = node.getBoundingClientRect();
      const args = {clientX:point ? x : box.x+box.width/2, clientY:point ? y : box.y+box.height/2, bubbles:true};
      for (const type of ["pointerover","pointerenter","pointermove"]) node.dispatchEvent(new PointerEvent(type,args));
      for (const type of ["mouseover","mouseenter","mousemove"]) node.dispatchEvent(new MouseEvent(type,args));
      return {ok:true};
    }
    if (action === "select") {
      if (!(node instanceof HTMLSelectElement) || !values.length || (!node.multiple && values.length > 1)) return null;
      const options = Array.from(node.options);
      const chosen = values.map(v => options.find(o => !o.matches(":disabled") && (o.label === v || o.value === v)));
      if (chosen.some(o => !o)) return null;
      for (const o of options) o.selected = chosen.includes(o);
      node.dispatchEvent(new Event("input",{bubbles:true}));
      node.dispatchEvent(new Event("change",{bubbles:true}));
      return {ok:true, selected:chosen.map(o => o.label.slice(0,128))};
    }
    if (action === "type") {
      if (!canEdit(node)) return null;
      node.focus();
      return {ok:edit(node,text,clear ? 0 : node.selectionStart ?? node.value.length,
                      clear ? node.value.length : node.selectionEnd ?? node.value.length)};
    }
    if (action !== "press") return null;
    if (ref || point) node.focus();
    const name = key === "Space" ? " " : key;
    const opts = {key:name,code:name === " " ? "Space" : name,bubbles:true,cancelable:true,shiftKey:shift};
    if (node.dispatchEvent(new KeyboardEvent("keydown",opts))) {
      if (name === "Tab") {
        const order = Array.from(document.querySelectorAll("a[href],button,input,textarea,select,[tabindex]"))
          .filter(el => eligible(el) && el.tabIndex >= 0);
        const current = order.indexOf(node);
        if (order.length) order[(current < 0 ? (shift ? order.length-1 : 0) :
          (current+(shift ? -1 : 1)+order.length)%order.length)].focus();
      } else if (name === "Enter" && node instanceof HTMLInputElement && node.form) {
        if (new URL(node.form.action).origin !== location.origin) return null;
        node.form.requestSubmit();
      } else if ((name === "Enter" || name === " ") && node.matches("button,a[href],input[type=checkbox],input[type=radio]")) {
        if (!click(node)) return null;
      } else if (canEdit(node) && node.selectionStart != null) {
        let start = node.selectionStart, end = node.selectionEnd;
        if (name === "Backspace" || name === "Delete") {
          if (start === end && name === "Backspace") start = Math.max(0,start-1);
          else if (start === end) end++;
          edit(node,"",start,Math.min(node.value.length,end));
        } else if (name === " " || (name === "Enter" && node instanceof HTMLTextAreaElement)) {
          edit(node,name === " " ? " " : "\n",start,end);
        } else if (["ArrowLeft","ArrowRight","Home","End"].includes(name)) {
          const next = {ArrowLeft:Math.max(0,start-1),ArrowRight:end+1,Home:0,End:node.value.length}[name];
          node.setSelectionRange(shift ? Math.min(start,next) : next,shift ? Math.max(end,next) : next);
        }
      } else if (name === "ArrowDown" || name === "ArrowUp") window.scrollBy(0,name === "ArrowDown" ? 48 : -48);
    }
    node.dispatchEvent(new KeyboardEvent("keyup",opts));
    return {ok:true};
    """#
}

// Loading can replace the JavaScript context. Spend the same deadline waiting
// for the committed document and then its DOM, without probing on a timer.
@MainActor
final class LoadWait {
    private var observer: NSKeyValueObservation?
    private var timer: Timer?
    private var done: ((Int?) -> Void)?

    init(_ web: WKWebView, timeout: Int, done: @escaping (Int?) -> Void) {
        self.done = done
        let seconds = Double(timeout) / 1000
        let expires = ProcessInfo.processInfo.systemUptime + seconds
        timer = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.cancel() }
        }
        observer = web.observe(\.isLoading, options: [.new]) { [weak self] web, _ in
            guard !web.isLoading else { return }
            DispatchQueue.main.async {
                let remaining = Int((expires - ProcessInfo.processInfo.systemUptime) * 1000)
                self?.finish(remaining > 0 ? remaining : nil)
            }
        }
    }

    func cancel() { finish(nil) }

    private func finish(_ remaining: Int?) {
        timer?.invalidate()
        observer?.invalidate()
        let result = done
        done = nil
        result?(remaining)
    }
}

extension WKWebView {
    func waitFor(_ check: BrowserWait, grant: Grant, finish: @escaping (Reply) -> Void) {
        let ref = reference(check.locator)
        guard ref.isEmpty || ref.hasPrefix(grant.id.uuidString + "-") else {
            finish(.error("That reference belongs to an earlier grant. Get a fresh snapshot."))
            return
        }
        let arguments: [String: Any] = [
            "site": grant.site.label, "ref": ref, "text": check.text ?? "", "part": check.urlIncludes ?? "",
            "timeout": min(9000, max(1, check.timeoutMs ?? 6000))
        ]
        isolated(Self.waitScript, arguments: arguments) { result in
            guard result?["ok"] as? Bool == true else {
                finish(.error("The page changed or the requested condition did not appear in time."))
                return
            }
            finish(.success(["ok": true]))
        }
    }

    private static let waitScript = #"""
    if (location.origin !== new URL(site).origin || (!text && !part && !ref)) return null;
    globalThis.orbitEndWait?.();
    return await new Promise(resolve => {
      let frame;
      const matches = () => {
        if (part && !(location.origin + location.pathname).includes(part)) return false;
        if (ref) {
          const node = globalThis.orbitReferences?.get(ref);
          if (!node?.isConnected || !node.getClientRects().length || getComputedStyle(node).visibility !== "visible") return false;
        }
        return !text || (document.body?.innerText || "").slice(0,262144).includes(text);
      };
      const check = () => { frame = null; if (matches()) finish(true); };
      const changed = () => { if (!frame) frame = requestAnimationFrame(check); };
      const mutations = new MutationObserver(changed);
      const deadline = setTimeout(() => finish(matches()), timeout);
      function finish(ok) {
        if (frame) cancelAnimationFrame(frame);
        mutations.disconnect();
        clearTimeout(deadline);
        removeEventListener("popstate", changed);
        delete globalThis.orbitEndWait;
        resolve({ok});
      }
      globalThis.orbitEndWait = () => finish(false);
      mutations.observe(document.documentElement,{subtree:true,attributes:true,childList:true,characterData:true});
      addEventListener("popstate",changed);
      check();
    });
    """#
}
