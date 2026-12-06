import SwiftUI

public struct FrostRGB: Sendable, Equatable {
    private let red: Double
    private let green: Double
    private let blue: Double

    public init(_ hex: UInt32) {
        red = Double((hex >> 16) & 255) / 255
        green = Double((hex >> 8) & 255) / 255
        blue = Double(hex & 255) / 255
    }

    private init(_ red: Double, _ green: Double, _ blue: Double) {
        self.red = red
        self.green = green
        self.blue = blue
    }

    public var color: Color { Color(.sRGB, red: red, green: green, blue: blue, opacity: 1) }

    public func blended(over base: Self, opacity: Double) -> Self {
        Self(red * opacity + base.red * (1 - opacity),
             green * opacity + base.green * (1 - opacity),
             blue * opacity + base.blue * (1 - opacity))
    }

    public func contrast(against other: Self) -> Double {
        func luminance(_ color: Self) -> Double {
            func linear(_ value: Double) -> Double {
                value <= 0.04045 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
        }
        let first = luminance(self) + 0.05
        let second = luminance(other) + 0.05
        return max(first, second) / min(first, second)
    }
}

public struct FrostTheme: Sendable {
    public let isDark: Bool
    public static let paper = Self(isDark: false)
    public static let obsidian = Self(isDark: true)
    public static let gutter: CGFloat = 16
    public static let hairline: CGFloat = 0.5
    public static let hitTarget: CGFloat = 44

    public var sheet: FrostRGB { FrostRGB(isDark ? 0x18181c : 0xfafafb) }
    public var backdrop: FrostRGB { FrostRGB(isDark ? 0x111114 : 0xececef) }
    public var sunken: FrostRGB { FrostRGB(isDark ? 0x212127 : 0xefeff2) }
    public var ink: FrostRGB { FrostRGB(isDark ? 0xf2f3f5 : 0x1a1b1e) }
    public var soft: FrostRGB { FrostRGB(isDark ? 0x9aa0ad : 0x5a5f6b) }
    public var muted: FrostRGB { FrostRGB(isDark ? 0x989eaa : 0x5d606d) }
    public var keycap: FrostRGB { FrostRGB(isDark ? 0xf2f3f5 : 0x1c1d21) }
    public var keycapInk: FrostRGB { FrostRGB(isDark ? 0x141518 : 0xfafafb) }
    public var ok: FrostRGB { FrostRGB(isDark ? 0x50c878 : 0x1f8a4c) }
    public var warning: FrostRGB { FrostRGB(isDark ? 0xe5a93c : 0xb87414) }
    public var danger: FrostRGB { FrostRGB(isDark ? 0xe26464 : 0xc43c3c) }
    public var dangerInk: FrostRGB { FrostRGB(isDark ? 0xf18c8c : 0x9b2525) }
    public var dangerKeycap: FrostRGB { FrostRGB(0xa52e2e) }
    public var dangerKeycapInk: FrostRGB { FrostRGB(0xffffff) }
    public var stroke: Color { (isDark ? Color.white : .black).opacity(isDark ? 0.09 : 0.085) }
    public var active: FrostRGB { FrostRGB(isDark ? 0xffffff : 0).blended(over: sheet, opacity: isDark ? 0.10 : 0.08) }
    public var hover: FrostRGB { FrostRGB(isDark ? 0xffffff : 0).blended(over: sheet, opacity: isDark ? 0.06 : 0.045) }
    public var warningWash: FrostRGB { warning.blended(over: sheet, opacity: isDark ? 0.12 : 0.10) }
    public var dangerWash: FrostRGB { danger.blended(over: sheet, opacity: isDark ? 0.12 : 0.10) }
    public var diffAdded: FrostRGB { ok.blended(over: sunken, opacity: isDark ? 0.14 : 0.11) }
    public var diffRemoved: FrostRGB { danger.blended(over: sunken, opacity: isDark ? 0.14 : 0.11) }
}

public struct FrostIcon: View {
    public enum Kind { case arrowRight, arrowUp, chevron, stop, work, lock, scan, close, terminal, codex, plus }
    public var kind: Kind
    public var size: CGFloat

    public init(_ kind: Kind, size: CGFloat = 15) { self.kind = kind; self.size = size }

    public var body: some View {
        Canvas { ctx, size in
            var context = ctx
            context.scaleBy(x: size.width / 24, y: size.height / 24)
            var path = Path()
            func points(_ values: [CGPoint]) {
                guard let first = values.first else { return }
                path.move(to: first)
                for point in values.dropFirst() { path.addLine(to: point) }
            }
            switch kind {
            case .arrowRight:
                points([.init(x: 4, y: 12), .init(x: 20, y: 12)])
                points([.init(x: 14, y: 6), .init(x: 20, y: 12), .init(x: 14, y: 18)])
            case .arrowUp:
                points([.init(x: 12, y: 19), .init(x: 12, y: 5)])
                points([.init(x: 6, y: 11), .init(x: 12, y: 5), .init(x: 18, y: 11)])
            case .chevron:
                points([.init(x: 6, y: 9), .init(x: 12, y: 15), .init(x: 18, y: 9)])
            case .stop:
                path.addRoundedRect(in: CGRect(x: 6, y: 6, width: 12, height: 12), cornerSize: CGSize(width: 2, height: 2))
            case .work:
                path.addRoundedRect(in: CGRect(x: 5, y: 4, width: 14, height: 16), cornerSize: CGSize(width: 2, height: 2))
                points([.init(x: 5, y: 9), .init(x: 19, y: 9)])
                points([.init(x: 9, y: 13), .init(x: 15, y: 13)])
            case .lock:
                path.addRoundedRect(in: CGRect(x: 6, y: 10, width: 12, height: 10), cornerSize: CGSize(width: 2, height: 2))
                path.move(to: CGPoint(x: 8, y: 10))
                path.addQuadCurve(to: CGPoint(x: 16, y: 10), control: CGPoint(x: 12, y: -2))
            case .scan:
                for (x, y, dx, dy) in [(4.0, 4.0, 5.0, 5.0), (20, 4, -5, 5), (20, 20, -5, -5), (4, 20, 5, -5)] {
                    points([.init(x: x + dx, y: y), .init(x: x, y: y), .init(x: x, y: y + dy)])
                }
                path.addRect(CGRect(x: 9, y: 9, width: 6, height: 6))
            case .close:
                points([.init(x: 6, y: 6), .init(x: 18, y: 18)])
                points([.init(x: 18, y: 6), .init(x: 6, y: 18)])
            case .terminal:
                points([.init(x: 5, y: 6), .init(x: 11, y: 12), .init(x: 5, y: 18)])
                points([.init(x: 13, y: 18), .init(x: 20, y: 18)])
            case .codex:
                // Desktop ExecutorIcon uses two opposite 3-point SVG arcs.
                context.scaleBy(x: 1.5, y: 1.5)
                path.addArc(center: CGPoint(x: 5.894, y: 7.136), radius: 3,
                            startAngle: .degrees(-45.405), endAngle: .degrees(107.334), clockwise: true)
                path.addLine(to: CGPoint(x: 8, y: 10))
                path.move(to: CGPoint(x: 8, y: 11))
                path.addArc(center: CGPoint(x: 10.106, y: 8.864), radius: 3,
                            startAngle: .degrees(134.595), endAngle: .degrees(287.334), clockwise: true)
                path.addLine(to: CGPoint(x: 8, y: 6))
            case .plus:
                points([.init(x: 12, y: 5), .init(x: 12, y: 19)])
                points([.init(x: 5, y: 12), .init(x: 19, y: 12)])
            }
            context.stroke(path, with: .foreground, style: StrokeStyle(lineWidth: 1.8, lineCap: .round, lineJoin: .round))
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}
