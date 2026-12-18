import SwiftUI

/// Turns terminal output with SGR colour codes into styled text.
struct ANSIParser {
    private var fg: Color? = nil
    private var bold = false
    private var dim = false
    private var italic = false
    private var underline = false

    static func color(_ n: Int) -> Color {
        switch n {
        case 0: return Theme.ansiBlack
        case 1: return Theme.red
        case 2: return Theme.green
        case 3: return Theme.yellow
        case 4: return Theme.blue
        case 5: return Theme.magenta
        case 6: return Theme.cyan
        case 7: return Theme.text
        case 8: return Theme.textDim
        case 9: return Theme.red.opacity(0.9)
        case 10: return Theme.green.opacity(0.9)
        case 11: return Theme.yellow.opacity(0.9)
        case 12: return Theme.blue.opacity(0.9)
        case 13: return Theme.magenta.opacity(0.9)
        case 14: return Theme.cyan.opacity(0.9)
        default: return Theme.text
        }
    }

    static func xterm(_ n: Int) -> Color {
        if n < 16 { return color(n) }
        if n >= 232 {
            let v = Double(8 + (n - 232) * 10) / 255
            return Color(red: v, green: v, blue: v)
        }
        let i = n - 16
        let steps: [Double] = [0, 95, 135, 175, 215, 255]
        return Color(red: steps[i / 36] / 255, green: steps[i / 6 % 6] / 255, blue: steps[i % 6] / 255)
    }

    /// Parses one line (without newline).
    mutating func line(_ s: String) -> AttributedString {
        var out = AttributedString()
        var text = ""
        let flush = { (text: inout String, out: inout AttributedString, p: ANSIParser) in
            guard !text.isEmpty else { return }
            var a = AttributedString(text)
            var c = p.fg ?? Theme.text
            if p.dim { c = c.opacity(0.55) }
            a.foregroundColor = c
            if p.bold { a.inlinePresentationIntent = .stronglyEmphasized }
            if p.italic { a.inlinePresentationIntent = (a.inlinePresentationIntent ?? []).union(.emphasized) }
            if p.underline { a.underlineStyle = .single }
            out += a
            text = ""
        }
        var chars = Array(s.unicodeScalars)
        var i = 0
        while i < chars.count {
            let ch = chars[i]
            if ch == "\u{1B}" && i + 1 < chars.count {
                if chars[i + 1] == "[" {
                    var j = i + 2
                    var params = ""
                    while j < chars.count, !(chars[j].value >= 0x40 && chars[j].value <= 0x7E) {
                        params.unicodeScalars.append(chars[j])
                        j += 1
                    }
                    if j < chars.count && chars[j] == "m" {
                        flush(&text, &out, self)
                        apply(params)
                    }
                    i = j + 1
                    continue
                } else if chars[i + 1] == "]" {
                    // OSC (title): skip to BEL or ST.
                    var j = i + 2
                    while j < chars.count && chars[j] != "\u{07}" && chars[j] != "\u{1B}" { j += 1 }
                    i = j + 1
                    continue
                }
                i += 2
                continue
            }
            if ch == "\t" {
                text += "    "
            } else if ch.value >= 0x20 || ch.value > 0x7F {
                text.unicodeScalars.append(ch)
            }
            i += 1
        }
        chars.removeAll()
        flush(&text, &out, self)
        return out
    }

    private mutating func apply(_ params: String) {
        let codes = params.isEmpty ? [0] : params.split(separator: ";", omittingEmptySubsequences: false).map { Int($0) ?? 0 }
        var k = 0
        while k < codes.count {
            let c = codes[k]
            switch c {
            case 0: fg = nil; bold = false; dim = false; italic = false; underline = false
            case 1: bold = true
            case 2: dim = true
            case 3: italic = true
            case 4: underline = true
            case 22: bold = false; dim = false
            case 23: italic = false
            case 24: underline = false
            case 30...37: fg = Self.color(c - 30)
            case 39: fg = nil
            case 90...97: fg = Self.color(c - 90 + 8)
            case 38:
                if k + 2 < codes.count && codes[k + 1] == 5 {
                    fg = Self.xterm(codes[k + 2]); k += 2
                } else if k + 4 < codes.count && codes[k + 1] == 2 {
                    fg = Color(red: Double(codes[k + 2]) / 255, green: Double(codes[k + 3]) / 255, blue: Double(codes[k + 4]) / 255); k += 4
                }
            case 48:
                if k + 1 < codes.count && codes[k + 1] == 5 { k += 2 } else if k + 1 < codes.count && codes[k + 1] == 2 { k += 4 }
            default: break
            }
            k += 1
        }
    }
}
