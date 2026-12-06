import SwiftUI

/// The desktop portrait uses a 100 × 100 view box and rotates around (42, 62).
public struct BotAvatar: View {
    public enum Coat: Int, CaseIterable, Sendable { case calico, ginger, tuxedo, siamese, blue, black, ragdoll, silver }
    public enum Head: Sendable { case none, beret, glasses, beanie, vermeer, straw, headphones, crown }
    public enum Neck: Sendable { case none, bowtie, scarf, sweater, moon, sailor, cape }
    public enum Executor: Sendable { case codex, acp }

    private let coat: Coat
    private let head: Head
    private let neck: Neck
    private let executor: Executor?
    private let size: CGFloat
    @Environment(\.colorScheme) private var scheme

    public init(coat: Coat, head: Head = .none, neck: Neck = .none, executor: Executor? = nil, size: CGFloat = 42) {
        self.coat = coat
        self.head = head
        self.neck = neck
        self.executor = executor
        self.size = size
    }

    public var body: some View {
        let theme = scheme == .dark ? FrostTheme.obsidian : .paper
        Canvas { canvas, size in
            var context = canvas
            context.scaleBy(x: size.width / 100, y: size.height / 100)
            let palette = Self.coats[coat.rawValue]
            let (fur, inner, cheek, nose, left, right, iris, paw) = palette
            let background = Self.backgrounds[coat.rawValue]
            context.fill(Path(CGRect(x: 0, y: 0, width: 100, height: 100)),
                         with: .color(color(theme.isDark ? background.1 : background.0)))
            ellipse(context, 82, 18, 14, 14, 0xffffff, opacity: 0.13)
            var portrait = context
            portrait.translateBy(x: 34, y: 74)
            portrait.rotate(by: .degrees(19))
            portrait.translateBy(x: -42, y: -62)
            draw(portrait, "M18 48 C13 24 22 12 36 22 L46 36 Z", left, stroke: ink, width: 4.2)
            draw(portrait, "M23 41 C21 28 25 21 33 27 L38 35 Z", inner)
            draw(portrait, "M56 34 L67 16 C80 12 87 24 81 46 Z", right, stroke: ink, width: 4.2)
            draw(portrait, "M62 33 L69 22 C76 21 79 28 75 40 Z", inner)
            draw(portrait, "M4 102 C2 64 16 32 50 32 C82 32 95 58 88 86 C83 102 68 110 46 110 Z", fur, stroke: ink, width: 4.2)
            switch coat {
            case .calico:
                draw(portrait, "M52 33 C72 34 86 45 89 60 C74 62 63 54 57 42 Z", right, opacity: 0.92)
                draw(portrait, "M16 50 C20 38 32 33 44 33 C42 47 30 55 16 56 Z", left, opacity: 0.92)
            case .ginger:
                draw(portrait, "M44 34 L48 45 M53 33 L54 45 M62 35 L60 45", stroke: 0xd97b34, width: 3.6)
                ellipse(portrait, 48, 82, 22, 14, 0xfff6ea, opacity: 0.9)
            case .tuxedo: draw(portrait, "M31 66 C39 58 58 58 65 68 C70 84 62 102 45 104 C28 102 25 82 31 66 Z", paw)
            case .siamese: ellipse(portrait, 51, 68, 18, 13, left, opacity: 0.88)
            case .blue:
                draw(portrait, "M36 74 C44 69 57 69 64 76 C66 86 58 95 48 95 C38 95 33 84 36 74 Z", 0xd8dee9, opacity: 0.85)
            case .ragdoll: draw(portrait, "M32 36 Q50 28 70 36 L67 52 Q56 49 50 42 Q44 49 34 52 Z", left)
            case .silver: draw(portrait, "M35 37 Q38 43 43 47 M49 34 L50 46 M64 36 Q62 43 57 47", stroke: 0x8a94a3, width: 3)
            case .black: break
            }
            for x in [29.0, 72.0] { ellipse(portrait, x, 72, 6.5, 4, cheek, opacity: coat == .black ? 0.45 : 0.65) }
            for x in [37.0, 63.0] {
                ellipse(portrait, x, 62, 6.2, 6.2, iris ?? ink)
                if iris != nil { ellipse(portrait, x + 0.6, 62, 3.1, 3.1, ink) }
                ellipse(portrait, x + 2.2, 59.6, 2.2, 2.2, 0xffffff)
            }
            draw(portrait, "M47 68 L53 68 L50 72 Z", nose)
            draw(portrait, "M43 75 Q46.5 79 50 74 Q53.5 79 57 75", stroke: coat == .black ? 0xe8dce0 : ink, width: 2.8)
            draw(portrait, "M16 66 L26 68 M15 74 L25 74 M75 68 L85 66 M75 74 L86 74",
                 stroke: coat == .black ? 0x8a8c99 : ink, width: 2.4, opacity: 0.7)
            accessories(portrait, accent: background.2)
            context.translateBy(x: 75, y: 91)
            context.rotate(by: .degrees(19))
            ellipse(context, 0, 0, 11, 8.5, paw, stroke: ink, width: 3.8)
            draw(context, "M-3 0 L-3 4 M3 -1 L3 3", stroke: ink, width: 2.2)
        }
        .frame(width: size, height: size)
        .clipShape(.rect(cornerRadius: size * 0.26))
        .overlay(alignment: .bottomTrailing) {
            if let executor { ExecutorIcon(executor: executor, theme: theme).offset(x: 2, y: 2) }
        }
        .accessibilityHidden(true)
    }

    private let ink: UInt32 = 0x241f1e

    private static let coats: [(UInt32, UInt32, UInt32, UInt32, UInt32, UInt32, UInt32?, UInt32)] = [
        (0xfffdf8, 0xf8b4b4, 0xf9a8a8, 0xe88585, 0xf4a259, 0x3d3a3e, nil, 0xfffdf8),
        (0xf4a45b, 0xf7b7a3, 0xf28a72, 0xd96b59, 0xf4a45b, 0xf4a45b, nil, 0xf4a45b),
        (0x363840, 0xf2a9b0, 0xf5a3ac, 0xeb8b95, 0x363840, 0x363840, nil, 0xfffdf9),
        (0xf5e9d6, 0xc79b8e, 0xe8a598, 0x3c2e29, 0x594740, 0x594740, 0x4fa3e3, 0xf5e9d6),
        (0x8d99ae, 0xe6a8b2, 0xeca6ae, 0x565d6d, 0x8d99ae, 0x8d99ae, 0xe39b2d, 0x8d99ae),
        (0x2e2f36, 0xd98e9b, 0xe28a9b, 0xe895a3, 0x2e2f36, 0x2e2f36, 0xf6c744, 0x2e2f36),
        (0xfdfbf7, 0xe5b0b8, 0xecaab0, 0xd98b98, 0x7c7480, 0x7c7480, 0x5fa8d3, 0xfdfbf7),
        (0xdce2e8, 0xedbec8, 0xeca6ae, 0xcf8396, 0xdce2e8, 0xdce2e8, 0x49a078, 0xdce2e8)
    ]
    private static let backgrounds: [(UInt32, UInt32, UInt32)] = [
        (0xdfe8ff, 0x243150, 0x5b7cfa), (0xfff0d6, 0x45341e, 0xf2a93b),
        (0xece2ff, 0x34274b, 0xa47cf0), (0xffe3df, 0x482826, 0xf06a5c),
        (0xdcf3f6, 0x1f373b, 0x55bac7), (0xecebe7, 0x30302e, 0x9e9b93),
        (0xffe0ee, 0x462535, 0xea72a5), (0xdcf4e7, 0x1f3b2e, 0x5ab885)
    ]

    private func accessories(_ context: GraphicsContext, accent: UInt32) {
        switch neck {
        case .none: break
        case .bowtie:
            draw(context, "M31 77 L43 82 L31 87 Z M55 77 L43 82 L55 87 Z", accent, stroke: ink, width: 2.2)
            ellipse(context, 43, 82, 3.4, 3.4, 0xfffdf9, stroke: ink, width: 2)
        case .scarf:
            draw(context, "M11 77 Q45 87 87 77 L85 90 Q48 101 8 90 Z M34 85 L36 99 L24 96 L24 82 Z", accent, stroke: ink, width: 2.4)
        case .sweater:
            draw(context, "M11 78 Q47 88 86 78 L83 102 L6 102 Z", accent, stroke: ink, width: 2.6)
            draw(context, "M19 83 L17 98 M29 85 L27 100 M39 86 L38 100 M49 87 V100 M59 86 V100 M69 85 L70 98",
                 stroke: 0xffffff, width: 2, opacity: 0.45)
        case .moon:
            draw(context, "M11 77 Q46 86 87 77", stroke: ink, width: 6.4)
            draw(context, "M11 77 Q46 86 87 77", stroke: accent, width: 3.6)
            ellipse(context, 42, 84, 5, 5, 0xf8ca4d, stroke: ink, width: 2.2)
            ellipse(context, 41, 84, 1.8, 2.2, 0xfff9e0)
        case .sailor:
            draw(context, "M11 77 L41 82 L87 76 L83 96 L41 101 L7 94 Z", accent, stroke: ink, width: 2.4)
            draw(context, "M18 81 L41 85 L77 80", stroke: 0xffffff, width: 2)
        case .cape:
            draw(context, "M11 77 Q45 87 87 77 L95 102 L2 102 Z", accent, stroke: ink, width: 2.5)
            ellipse(context, 43, 84, 3.2, 3.2, 0xf8ca4b, stroke: ink, width: 1.8)
        }
        var accessory = context
        switch head {
        case .none: break
        case .beret:
            accessory.translateBy(x: 48, y: 27)
            accessory.rotate(by: .degrees(-8))
            ellipse(accessory, 0, 4, 22, 9, accent, stroke: ink, width: 2.6)
            draw(accessory, "M0 -5 L3 -10", stroke: ink, width: 2.6)
        case .glasses:
            for x in [37.0, 63.0] { ellipse(context, x, 62, 10.6, 10.6, 0xffffff, opacity: 0.18, stroke: ink, width: 2.4) }
            draw(context, "M47.6 62 H52.4", stroke: ink, width: 2.4)
        case .beanie:
            accessory.translateBy(x: 49, y: 26)
            draw(accessory, "M-19 8 C-18 -8 18 -8 19 8 Z", accent, stroke: ink, width: 2.5)
            shape(accessory, Path(roundedRect: CGRect(x: -21, y: 5, width: 42, height: 7), cornerRadius: 3.5),
                  accent, stroke: ink, width: 2.4)
            ellipse(accessory, 0, -7, 4.5, 4.5, 0xfffdf9, stroke: ink, width: 2.2)
        case .vermeer:
            ellipse(context, 18.4, 46, 4.4, 4.4, 0xfffdf9, stroke: ink, width: 2)
            ellipse(context, 17.2, 44.8, 1.2, 1.2, 0xffffff)
        case .straw:
            accessory.translateBy(x: 50, y: 26)
            accessory.rotate(by: .degrees(-5))
            ellipse(accessory, 0, 7, 28, 6.5, 0xf2d184, stroke: ink, width: 2.4)
            draw(accessory, "M-14 6 C-13 -7 13 -7 14 6 Z", 0xf2d184, stroke: ink, width: 2.4)
            draw(accessory, "M-13 4 H13", stroke: accent, width: 3.2)
        case .headphones:
            draw(context, "M11 60 C9 20 92 20 88 60", stroke: ink, width: 4)
            for x in [6.0, 83.0] {
                shape(context, Path(roundedRect: CGRect(x: x, y: 53, width: 10, height: 18), cornerRadius: 4.5),
                      accent, stroke: ink, width: 2.3)
            }
        case .crown:
            accessory.translateBy(x: 50, y: 26)
            accessory.rotate(by: .degrees(-5))
            draw(accessory, "M-12 7 L-15 -6 L-5 1 L0 -9 L5 1 L15 -6 L12 7 Z", 0xf9ca4b, stroke: ink, width: 2.4)
            ellipse(accessory, 0, 2, 2.2, 2.2, accent)
        }
    }

    private func color(_ value: UInt32) -> Color { FrostRGB(value).color }

    private func shape(_ context: GraphicsContext, _ path: Path, _ fill: UInt32?, stroke: UInt32?,
                       width: CGFloat, opacity: Double = 1) {
        if let fill { context.fill(path, with: .color(color(fill).opacity(opacity))) }
        if let stroke {
            context.stroke(path, with: .color(color(stroke).opacity(fill == nil ? opacity : 1)),
                           style: StrokeStyle(lineWidth: width, lineCap: .round, lineJoin: .round))
        }
    }

    private func ellipse(_ context: GraphicsContext, _ x: Double, _ y: Double, _ rx: Double, _ ry: Double,
                         _ fill: UInt32, opacity: Double = 1, stroke: UInt32? = nil, width: CGFloat = 1) {
        shape(context, Path(ellipseIn: CGRect(x: x - rx, y: y - ry, width: 2 * rx, height: 2 * ry)),
              fill, stroke: stroke, width: width, opacity: opacity)
    }

    private func draw(_ context: GraphicsContext, _ commands: String, _ fill: UInt32? = nil,
                      stroke: UInt32? = nil, width: CGFloat = 1, opacity: Double = 1) {
        // This subset is used only by the static SVG coordinates above.
        let tokens = commands.flatMap { character in character.isLetter ? [Character(" "), character, Character(" ")] : [character] }
        var values = String(tokens).split(separator: " ").makeIterator()
        func number() -> CGFloat { values.next().flatMap { Double($0) }.map { CGFloat($0) } ?? 0 }
        func point() -> CGPoint { CGPoint(x: number(), y: number()) }
        var path = Path()
        while let token = values.next() {
            switch token {
            case "M": path.move(to: point())
            case "L": path.addLine(to: point())
            case "H": path.addLine(to: CGPoint(x: number(), y: path.currentPoint?.y ?? 0))
            case "V": path.addLine(to: CGPoint(x: path.currentPoint?.x ?? 0, y: number()))
            case "Q":
                let control = point()
                path.addQuadCurve(to: point(), control: control)
            case "C":
                let first = point()
                let second = point()
                path.addCurve(to: point(), control1: first, control2: second)
            case "Z": path.closeSubpath()
            default: break
            }
        }
        shape(context, path, fill, stroke: stroke, width: width, opacity: opacity)
    }
}

public struct ExecutorIcon: View {
    let executor: BotAvatar.Executor
    let theme: FrostTheme

    public var body: some View {
        FrostIcon(executor == .codex ? .spark : .terminal, size: 11)
            .frame(width: 16, height: 16)
            .foregroundStyle(theme.ink.color)
            .background(theme.sheet.color, in: .rect(cornerRadius: 5))
    }
}
