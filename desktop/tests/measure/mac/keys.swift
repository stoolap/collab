import AppKit

let args = CommandLine.arguments
guard args.count >= 3, let pid = Int32(args[1]) else { exit(2) }
let chord = args[2]
if chord == "front" {
    exit(NSWorkspace.shared.frontmostApplication?.processIdentifier == pid ? 0 : 3)
}
if chord == "capture" {
    print(CGPreflightScreenCaptureAccess() ? "true" : "false")
    exit(0)
}
if chord == "screen" {
    let session = CGSessionCopyCurrentDictionary() as? [String: Any]
    let locked = session?["CGSSessionScreenIsLocked"] as? Bool ?? false
    let asleep = CGDisplayIsAsleep(CGMainDisplayID()) != 0
    let front = NSWorkspace.shared.frontmostApplication
    let name = front?.bundleIdentifier?.lowercased() ?? ""
    let protected = locked || asleep || name.contains("screensaver") || name.contains("loginwindow")
    print("locked=\(locked) displayAsleep=\(asleep) front=\(protected ? "lock or screensaver" : front?.processIdentifier == pid ? "fixture" : "other")")
    exit(protected ? 3 : 0)
}
func idleSeconds() -> Double {
    let events: [CGEventType] = [.keyDown, .leftMouseDown, .rightMouseDown, .otherMouseDown, .mouseMoved, .scrollWheel]
    return events.map { CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: $0) }.min() ?? 0
}
if chord == "idle" {
    let idle = idleSeconds()
    print(Int(idle))
    exit(idle >= 60 ? 0 : 3)
}
guard args.count >= 4 else { exit(2) }
let codes: [String: CGKeyCode] = ["A": 0, "B": 11, "D": 2, "E": 14, "F": 3, "G": 5,
    "S": 1, "Z": 6, "Space": 49, "Escape": 53, "Backspace": 51, "Left": 123,
    "Right": 124, "Down": 125, "Up": 126, "Return": 36,
    "1": 18, "2": 19, "3": 20, "4": 21, "N": 45, "W": 13, "P": 35, "[": 33, "]": 30]
let flags: [String: CGEventFlags] = ["plain": [], "shift": .maskShift, "cmd": .maskCommand,
    "shift-cmd": [.maskCommand, .maskShift]]
guard let modifiers = flags[chord] else { exit(2) }
// #45214: "@30" waits 30 ms in place of the usual time after the key before it; "cmd:2" is one key with Command.
let strokes = Array(args.dropFirst(3))
for (i, stroke) in strokes.enumerated() {
    if stroke.hasPrefix("@"), let ms = Double(stroke.dropFirst()) { Thread.sleep(forTimeInterval: ms / 1000); continue }
    let command = stroke.hasPrefix("cmd:"), modifiers: CGEventFlags = command ? .maskCommand : modifiers
    guard let code = codes[command ? String(stroke.dropFirst(4)) : stroke] else { exit(2) }
    for down in [true, false] {
        guard idleSeconds() >= 60, NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { exit(3) }
        guard let key = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else { exit(4) }
        key.flags = modifiers
        key.postToPid(pid)
    }
    if !(i + 1 < strokes.count && strokes[i + 1].hasPrefix("@")) { Thread.sleep(forTimeInterval: 0.08) }
}
