import Foundation

public struct DiffDocument: Sendable {
    public struct Line: Identifiable, Sendable {
        public enum Kind: Sendable { case header, context, addition, deletion }
        public let id: Int
        public let kind: Kind
        public let oldNumber: Int?
        public let newNumber: Int?
        public let text: String
    }

    public struct File: Identifiable, Sendable {
        public let id: Int
        public fileprivate(set) var oldPath = ""
        public fileprivate(set) var newPath = ""
        public fileprivate(set) var lines: [Line] = []
        public var path: String { newPath.isEmpty || newPath == "/dev/null" ? oldPath : newPath }

        var visibleLines: [Line] {
            guard !path.isEmpty else { return lines }
            return lines.filter {
                guard $0.kind == .header else { return true }
                // The file header already exposes both jump and comment affordances.
                return !$0.text.hasPrefix("diff --git ") && !$0.text.hasPrefix("--- ") && !$0.text.hasPrefix("+++ ")
            }
        }

        public var pairedLines: [Pair] {
            var result: [Pair] = []
            var deletes: [Line] = []
            var adds: [Line] = []
            func flush() {
                for index in 0..<max(deletes.count, adds.count) {
                    result.append(Pair(id: result.count,
                                       old: index < deletes.count ? deletes[index] : nil,
                                       new: index < adds.count ? adds[index] : nil))
                }
                deletes.removeAll(keepingCapacity: true)
                adds.removeAll(keepingCapacity: true)
            }
            for line in visibleLines {
                switch line.kind {
                case .deletion: deletes.append(line)
                case .addition: adds.append(line)
                case .header, .context:
                    flush()
                    result.append(Pair(id: result.count, old: line, new: line))
                }
            }
            flush()
            return result
        }
    }

    public struct Pair: Identifiable, Sendable {
        public let id: Int
        public let old: Line?
        public let new: Line?
    }

    public let files: [File]

    public init(_ diff: String) {
        var files: [File] = []
        var file = File(id: 0)
        var hunk: Hunk?
        for (index, raw) in diff.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            let line = String(raw.last == "\r" ? raw.dropLast() : raw)
            if line.hasPrefix("diff --git ") {
                if !file.lines.isEmpty { files.append(file) }
                file = File(id: index)
                hunk = nil
            } else if line.hasPrefix("@@ ") {
                hunk = Hunk(line)
            } else if hunk?.isFinished != false, line.hasPrefix("--- ") {
                if !file.newPath.isEmpty { files.append(file); file = File(id: index) }
                file.oldPath = Self.path(line.dropFirst(4))
            } else if hunk?.isFinished != false, line.hasPrefix("+++ ") {
                file.newPath = Self.path(line.dropFirst(4))
            } else if var current = hunk, let first = line.first, let data = current.advance(first) {
                file.lines.append(Line(id: index, kind: data.0, oldNumber: data.1,
                                       newNumber: data.2, text: String(line.dropFirst())))
                hunk = current
                continue
            }
            if !line.isEmpty {
                file.lines.append(Line(id: index, kind: .header, oldNumber: nil, newNumber: nil, text: line))
            }
        }
        if !file.lines.isEmpty { files.append(file) }
        self.files = files
    }

    private struct Hunk {
        var old: Int
        var new: Int
        var oldRemaining: Int
        var newRemaining: Int
        var isFinished: Bool { oldRemaining == 0 && newRemaining == 0 }

        init?(_ line: String) {
            let fields = line.split(separator: " ")
            guard fields.count >= 4, fields[1].first == "-", fields[2].first == "+",
                  let old = Self.range(fields[1].dropFirst()), let new = Self.range(fields[2].dropFirst()) else { return nil }
            (self.old, oldRemaining) = old
            (self.new, newRemaining) = new
        }

        static func range(_ field: Substring) -> (Int, Int)? {
            let parts = field.split(separator: ",", omittingEmptySubsequences: false)
            guard let start = parts.first.flatMap({ Int($0) }), start >= 0 else { return nil }
            let count = parts.count == 1 ? 1 : Int(parts[1])
            guard parts.count <= 2, let count, count >= 0, count <= Int.max - start else { return nil }
            return (start, count)
        }

        mutating func advance(_ prefix: Character) -> (Line.Kind, Int?, Int?)? {
            let oldLine = old
            let newLine = new
            switch prefix {
            case "-" where oldRemaining > 0:
                old += 1; oldRemaining -= 1
                return (.deletion, oldLine, nil)
            case "+" where newRemaining > 0:
                new += 1; newRemaining -= 1
                return (.addition, nil, newLine)
            case " " where oldRemaining > 0 && newRemaining > 0:
                old += 1; new += 1; oldRemaining -= 1; newRemaining -= 1
                return (.context, oldLine, newLine)
            default: return nil
            }
        }
    }

    private static func path(_ field: Substring) -> String {
        let name = field.split(separator: "\t", maxSplits: 1).first ?? field
        let bytes = Array(name.utf8)
        var decoded: String
        if bytes.first == 34, bytes.last == 34, bytes.count >= 2 {
            var result: [UInt8] = []
            var index = 1
            while index < bytes.count - 1 {
                let byte = bytes[index]
                index += 1
                guard byte == 92, index < bytes.count - 1 else { result.append(byte); continue }
                let escaped = bytes[index]
                index += 1
                switch escaped {
                case 110: result.append(10)
                case 116: result.append(9)
                case 114: result.append(13)
                case 48...51 where index + 1 < bytes.count - 1
                    && (48...55).contains(bytes[index]) && (48...55).contains(bytes[index + 1]):
                    result.append((escaped - 48) * 64 + (bytes[index] - 48) * 8 + bytes[index + 1] - 48)
                    index += 2
                default: result.append(escaped)
                }
            }
            decoded = String(decoding: result, as: UTF8.self)
        } else {
            decoded = String(name)
        }
        if decoded.hasPrefix("a/") || decoded.hasPrefix("b/") { decoded.removeFirst(2) }
        return decoded
    }
}
