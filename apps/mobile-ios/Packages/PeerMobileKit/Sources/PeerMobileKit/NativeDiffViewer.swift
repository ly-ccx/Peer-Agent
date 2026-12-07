import SwiftUI

public struct NativeDiffViewer: View {
    let title: String
    let document: DiffDocument
    let comment: (String) -> Void
    let close: () -> Void
    @Environment(\.colorScheme) private var scheme

    public init(title: String, document: DiffDocument, comment: @escaping (String) -> Void, close: @escaping () -> Void) {
        self.title = title
        self.document = document
        self.comment = comment
        self.close = close
    }

    public var body: some View {
        VStack(spacing: 0) {
            SheetHeading(title: title, close: close)
            GeometryReader { geometry in
                ScrollViewReader { proxy in
                    VStack(spacing: 0) {
                        Menu {
                            ForEach(document.files) { file in
                                Button(file.path.isEmpty ? title : file.path) { proxy.scrollTo(file.id, anchor: .top) }
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Text("跳转文件")
                                FrostIcon(.chevron, size: 11)
                            }
                        }
                        .buttonStyle(FrostButton(role: .chip))
                        .disabled(document.files.isEmpty)
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: 0) {
                                ForEach(document.files) { file in
                                    header(file).id(file.id)
                                    if geometry.size.width > geometry.size.height && geometry.size.width >= 560 {
                                        ForEach(file.pairedLines) { pair in
                                            HStack(alignment: .top, spacing: 0) {
                                                code(pair.old, side: .old)
                                                    .overlay(alignment: .trailing) {
                                                        Rectangle().fill(scheme.frost.stroke).frame(width: FrostTheme.hairline)
                                                    }
                                                code(pair.new, side: .new)
                                            }
                                        }
                                    } else {
                                        ForEach(file.visibleLines) { line in code(line, side: .unified) }
                                    }
                                }
                            }
                            .padding(.horizontal, FrostTheme.gutter)
                        }
                    }
                }
            }
        }
        .background(scheme.frost.sheet.color)
    }

    private func header(_ file: DiffDocument.File) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(file.path.isEmpty ? title : file.path)
                .font(.subheadline.monospaced().weight(.semibold)).textSelection(.enabled)
                .padding(.top, 8)
            if !file.path.isEmpty {
                Button("在对话中评论此文件") { comment(file.path) }
                    .buttonStyle(FrostButton(role: .chip))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 8)
        .background(scheme.frost.sunken.color)
    }

    private enum Side { case old, new, unified }

    private func code(_ line: DiffDocument.Line?, side: Side) -> some View {
        let theme = scheme.frost
        let fill: FrostRGB = switch line?.kind {
        case .addition: theme.diffAdded
        case .deletion: theme.diffRemoved
        case .header: theme.sunken
        default: theme.sheet
        }
        return HStack(alignment: .top, spacing: 5) {
            if side != .new { lineNumber(line?.oldNumber) }
            if side != .old { lineNumber(line?.newNumber) }
            Text(line.map { source in
                let sign = source.kind == .addition ? "+ " : source.kind == .deletion ? "− " : ""
                return sign + source.text
            } ?? "")
            .foregroundStyle(line?.kind == .header ? theme.soft.color : theme.ink.color)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.caption.monospaced())
        .padding(.horizontal, 4)
        .padding(.vertical, 3)
        .background(fill.color)
    }

    private func lineNumber(_ number: Int?) -> some View {
        Text(number.map { String($0) } ?? "")
            .foregroundStyle(scheme.frost.muted.color).frame(minWidth: 24, alignment: .trailing)
    }
}
