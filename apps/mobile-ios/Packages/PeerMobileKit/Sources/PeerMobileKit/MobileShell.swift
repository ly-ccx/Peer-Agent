import SwiftUI

// Use the SwiftUI property wrapper with command-line toolchains that omit the newer macro.
typealias ViewState<Value> = SwiftUI.State<Value>

struct FrostDivider: View {
    @Environment(\.colorScheme) private var scheme
    var body: some View {
        Rectangle().fill(scheme.frost.stroke).frame(height: FrostTheme.hairline).accessibilityHidden(true)
    }
}

extension ColorScheme {
    var frost: FrostTheme { self == .dark ? .obsidian : .paper }
}

struct ScreenHeader<Trailing: View>: View {
    let title: String
    var subtitle: String?
    @ViewBuilder var trailing: Trailing
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .center, spacing: 8) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.headline).accessibilityAddTraits(.isHeader)
                    if let subtitle { Text(subtitle).font(.caption).foregroundStyle(scheme.frost.soft.color) }
                }
                Spacer(minLength: 0)
                trailing
            }
            .padding(.horizontal, FrostTheme.gutter)
            .frame(minHeight: FrostTheme.hitTarget)
            FrostDivider()
        }
    }
}

struct FrostButton: ButtonStyle {
    enum Role { case normal, secondary, primary, danger, chip }
    let role: Role
    @Environment(\.colorScheme) private var scheme

    func makeBody(configuration: Configuration) -> some View {
        let theme = scheme.frost
        let fill: FrostRGB = switch role {
        case .normal: theme.sheet
        case .chip, .secondary: theme.sunken
        case .primary: theme.keycap
        case .danger: theme.dangerKeycap
        }
        let text: FrostRGB = switch role {
        case .primary: theme.keycapInk
        case .danger: theme.dangerKeycapInk
        default: theme.ink
        }
        configuration.label
            .font(.subheadline.weight(.semibold))
            .multilineTextAlignment(.center)
            .padding(.horizontal, 10)
            .padding(.vertical, role == .chip ? 5 : 8)
            .frame(minHeight: role == .chip ? nil : FrostTheme.hitTarget)
            .background(fill.color, in: .rect(cornerRadius: 8))
            .foregroundStyle(text.color)
            .frame(minHeight: FrostTheme.hitTarget)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.75 : 1)
    }
}

struct StatusDot: View {
    let status: WorkStatus
    @Environment(\.colorScheme) private var scheme
    var body: some View {
        let theme = scheme.frost
        let color: FrostRGB = switch status {
        case .running: theme.ok
        case .needsAttention: theme.warning
        case .idle: theme.soft
        }
        Circle().fill(color.color).frame(width: 9, height: 9)
            .accessibilityLabel(status == .running ? "运行中" : status == .needsAttention ? "待处理" : "空闲")
    }
}

struct SheetHeading: View {
    let title: String
    var close: () -> Void

    var body: some View {
        ScreenHeader(title: title) {
            Button(action: close) { FrostIcon(.close).frame(width: 44, height: 44) }
                .buttonStyle(.plain)
                .accessibilityLabel("关闭")
        }
    }
}

public struct MobileShell: View {
    @Bindable private var model: MobileModel
    private let openPairing: () -> Void
    @Environment(\.colorScheme) private var scheme

    public init(model: MobileModel, openPairing: @escaping () -> Void) {
        self.model = model
        self.openPairing = openPairing
    }

    public var body: some View {
        VStack(spacing: 0) {
            ZStack {
                ColleaguesTabView(model: model).modifier(TabVisibility(visible: model.tab == .colleagues))
                ConversationTabView(model: model).modifier(TabVisibility(visible: model.tab == .conversation))
                ApprovalsTabView(model: model).modifier(TabVisibility(visible: model.tab == .approvals))
                HostsAndEnginesTabView(model: model, openPairing: openPairing)
                    .modifier(TabVisibility(visible: model.tab == .hosts))
            }
            FrostDivider()
            HStack(spacing: 0) {
                ForEach(MobileModel.Tab.allCases) { tab in
                    Button {
                        model.tab = tab
                    } label: {
                        Text(tab.rawValue)
                            .font(.caption.weight(model.tab == tab ? .semibold : .regular))
                            .foregroundStyle(model.tab == tab ? scheme.frost.ink.color : scheme.frost.muted.color)
                            .frame(maxWidth: .infinity, minHeight: FrostTheme.hitTarget)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(model.tab == tab ? .isSelected : [])
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
        }
        .background(scheme.frost.sheet.color.ignoresSafeArea())
        .foregroundStyle(scheme.frost.ink.color)
        .tint(scheme.frost.ink.color)
        .alert("Peer", isPresented: Binding(get: { model.errorMessage != nil }, set: { if !$0 { model.errorMessage = nil } })) {
            Button("好", role: .cancel) { model.errorMessage = nil }
        } message: { Text(model.errorMessage ?? "") }
    }
}

private struct TabVisibility: ViewModifier {
    let visible: Bool
    func body(content: Content) -> some View {
        content.opacity(visible ? 1 : 0).allowsHitTesting(visible).accessibilityHidden(!visible)
    }
}

public struct ColleaguesTabView: View {
    let model: MobileModel
    @Environment(\.colorScheme) private var scheme

    private var rows: [Projection] {
        model.state.colleagues.colleagues.filter { model.selectedHost == nil || $0.id.host == model.selectedHost }
    }

    private var attentionCount: Int {
        let inScope: (HostedID) -> Bool = { model.selectedHost == nil || $0.host == model.selectedHost }
        return model.state.approvals.pending.filter { inScope($0.id) }.count
            + model.state.approvals.questions.filter { inScope($0.id) }.count
    }

    public var body: some View {
        VStack(spacing: 0) {
            ScreenHeader(title: "同事") {
                Menu {
                    Button("全部宿主机") { model.selectedHost = nil }
                    ForEach(model.state.hosts.hosts) { host in Button(host.name) { model.selectedHost = host.id } }
                } label: {
                    HStack(spacing: 5) {
                        if model.state.hosts.hosts.contains(where: { $0.link != nil }) { StatusDot(status: .running) }
                        Text(model.selectedHost.map(model.hostName) ?? "全部宿主机 (\(model.state.hosts.hosts.count))")
                        FrostIcon(.chevron, size: 11)
                    }
                }
                .buttonStyle(FrostButton(role: .chip))
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if attentionCount > 0 {
                        Button {
                            model.tab = .approvals
                        } label: {
                            HStack {
                                Text("\(attentionCount) 项待处理").font(.subheadline.weight(.semibold))
                                Spacer()
                                Text("查看").font(.caption)
                                FrostIcon(.arrowRight, size: 12)
                            }
                            .padding(.horizontal, 12)
                            .frame(minHeight: FrostTheme.hitTarget)
                            .background(scheme.frost.warningWash.color, in: .rect(cornerRadius: 10))
                        }
                        .buttonStyle(.plain)
                    }
                    let pinned = model.pins.compactMap { id in rows.first { $0.id == id } }
                    if !pinned.isEmpty {
                        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 10), count: 3), spacing: 10) {
                            ForEach(pinned) { row in
                                Button { model.open(row.id) } label: {
                                    VStack(spacing: 5) {
                                        avatar(row, size: 42)
                                        Text(row.title).font(.caption).multilineTextAlignment(.center)
                                    }
                                    .frame(maxWidth: .infinity, minHeight: FrostTheme.hitTarget)
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .contextMenu {
                                    Button("向前移动") { model.movePin(row.id, by: -1) }
                                    Button("向后移动") { model.movePin(row.id, by: 1) }
                                    Button("取消置顶") { model.togglePin(row.id) }
                                }
                            }
                        }
                        FrostDivider()
                    }
                    if rows.isEmpty { Text("等待宿主机同步同事列表").font(.subheadline).foregroundStyle(scheme.frost.soft.color) }
                    LazyVStack(spacing: 0) {
                        ForEach(rows) { row in
                            Button { model.open(row.id) } label: {
                                HStack(spacing: 10) {
                                    if let status = row.status { StatusDot(status: status) }
                                    if !row.groupMembers.isEmpty { avatar(row, size: 21) }
                                    VStack(alignment: .leading, spacing: 3) {
                                        HStack(alignment: .firstTextBaseline) {
                                            Text(row.title).font(.subheadline.weight(.semibold))
                                            Spacer(minLength: 6)
                                            Text(model.hostName(row.id.host)).font(.caption2).foregroundStyle(scheme.frost.muted.color)
                                        }
                                        Text(row.detail).font(.caption).lineLimit(2).foregroundStyle(scheme.frost.soft.color)
                                    }
                                }
                                .padding(.vertical, 8)
                                .frame(minHeight: 48)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .contextMenu {
                                Button(model.pins.contains(row.id) ? "取消置顶" : "置顶同事") { model.togglePin(row.id) }
                            }
                            if row.id != rows.last?.id { FrostDivider() }
                        }
                    }
                }
                .padding(.horizontal, FrostTheme.gutter)
                .padding(.vertical, 12)
            }
        }
    }

    @ViewBuilder private func avatar(_ row: Projection, size: CGFloat) -> some View {
        if !row.groupMembers.isEmpty {
            HStack(spacing: -5) {
                ForEach(Array(row.groupMembers.prefix(3)), id: \.self) { id in BotAvatar(coat: coat(id), size: size) }
            }
        } else {
            BotAvatar(coat: coat(row.id), executor: row.executor.map { $0 == "codex" ? .codex : .acp }, size: size)
        }
    }

    private func coat(_ id: HostedID) -> BotAvatar.Coat {
        if let coat = model.state.colleagues.colleagues.first(where: { $0.id == id })?.coat { return coat }
        let index = id.value.utf8.reduce(0) { ($0 * 31 + Int($1)) % BotAvatar.Coat.allCases.count }
        return BotAvatar.Coat.allCases[index]
    }
}
