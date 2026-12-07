import SwiftUI

public struct ConversationTabView: View {
    private enum Sheet: Identifiable {
        case worksite, handoff, diff(Projection), artifact(Projection)
        var id: String {
            switch self {
            case .worksite: "worksite"
            case .handoff: "handoff"
            case let .diff(row): "diff-\(row.id.host)-\(row.id.value)"
            case let .artifact(row): "artifact-\(row.id.host)-\(row.id.value)"
            }
        }
    }

    @Bindable var model: MobileModel
    @ViewState private var sheet: Sheet?
    @FocusState private var editing: Bool
    @ViewState private var focusAfterDiff = false
    @ViewState private var readingTail = true
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public var body: some View {
        let current = model.thread
        let conversations = model.state.conversation
        let title = conversations.threads.first { $0.id == current }?.title
            ?? model.state.colleagues.colleagues.first { $0.id == current }?.title ?? "对话"
        VStack(spacing: 0) {
            ScreenHeader(title: title, subtitle: subtitle) {
                if current != nil {
                    Button { editing = false; sheet = .worksite } label: {
                        HStack(spacing: 5) { Text("工作现场"); FrostIcon(.work, size: 13) }
                    }
                    .buttonStyle(FrostButton(role: .chip))
                    .accessibilityIdentifier("worksite")
                }
            }
            if let current {
                transcript(target: current, conversations: conversations)
                    .id(current)
                if let run = conversations.currentRuns[current] {
                    stopBar(current, run: run).padding(.horizontal, FrostTheme.gutter).padding(.bottom, 8)
                }
                composer(title)
            } else {
                ScrollView {
                    Text("从同事列表打开对话").font(.subheadline).foregroundStyle(scheme.frost.soft.color)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(FrostTheme.gutter)
                }
            }
        }
        .onChange(of: model.tab) { _, tab in if tab != .conversation { editing = false } }
        .onChange(of: model.thread) { _, _ in readingTail = true }
        .sheet(item: $sheet, onDismiss: {
            model.clearHandoff()
            if focusAfterDiff { focusAfterDiff = false; editing = true }
        }) { panel in
            switch panel {
            case .worksite:
                if let host = model.thread?.host {
                    WorksiteSheet(model: model, host: host, showArtifact: { sheet = .artifact($0) },
                                  showDiff: { sheet = .diff($0) }, close: { sheet = nil })
                        .presentationDetents([.medium, .large])
                }
            case .handoff:
                HandoffSheet(model: model) { sheet = nil }.presentationDetents([.medium, .large])
            case let .diff(row):
                NativeDiffViewer(title: row.title, document: DiffDocument(row.detail)) { path in
                    model.comment(on: path)
                    focusAfterDiff = true
                    sheet = nil
                } close: { sheet = nil }
            case let .artifact(row):
                VStack(spacing: 0) {
                    SheetHeading(title: row.title) { sheet = nil }
                    ScrollView {
                        Text(row.detail).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                            .padding(FrostTheme.gutter)
                    }
                }
                .background(scheme.frost.sheet.color)
            }
        }
    }

    private var subtitle: String? {
        guard let target = model.thread else { return nil }
        let name = model.hostName(target.host)
        switch model.engineBinding {
        case let .locked(engine): return "\(name) · 已锁定 \(engine.label)"
        case let .readOnly(engine): return "\(name) · \(engine?.label ?? "原对话") · 只读"
        default: return name
        }
    }

    private func transcript(target: HostedID, conversations: ConversationTabViewModel) -> some View {
        let messages = conversations.messages.filter { $0.target == target }
        let lastMessage = messages.last
        let initialBotThread = model.state.colleagues.colleagues.first { $0.conversation == target }?.id
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if let origin = conversations.handoffOrigins[target], conversations.threads.contains(where: { $0.id == origin }) {
                        Button("查看交接来源") { model.open(origin) }.buttonStyle(FrostButton(role: .chip))
                    }
                    if let destination = conversations.handoffDestinations[target],
                       conversations.threads.contains(where: { $0.id == destination }) {
                        Button("打开交接后的对话") { model.open(destination) }.buttonStyle(FrostButton(role: .chip))
                    }
                    ForEach(messages) { message in
                        HStack(spacing: 0) {
                            if message.isUser { Spacer(minLength: 28) }
                            Text(message.text)
                                .font(.subheadline)
                                .textSelection(.enabled)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                                .background(message.isUser ? scheme.frost.sunken.color : scheme.frost.hover.color,
                                            in: .rect(cornerRadius: 12))
                            if !message.isUser { Spacer(minLength: 28) }
                        }
                    }
                    if let traces = conversations.toolTraces[target], !traces.isEmpty {
                        DisclosureGroup("工具轨迹") {
                            ForEach(traces) { row in
                                VStack(alignment: .leading) {
                                    Text(row.title).font(.caption.weight(.semibold))
                                    Text(row.detail).font(.caption.monospaced()).textSelection(.enabled)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.vertical, 4)
                            }
                        }
                        .font(.subheadline)
                    }
                    ForEach(conversations.diffs.filter { $0.id.host == target.host }) { row in diffPreview(row) }
                    ForEach(conversations.outbox.filter { entry in
                        entry.status != .withdrawn && (entry.target == target || entry.target == initialBotThread)
                    }) { outbox in
                        outboxRow(outbox)
                    }
                    Color.clear.frame(height: 1).id("transcript-end").accessibilityHidden(true)
                        .onAppear { readingTail = true }
                }
                .padding(.horizontal, FrostTheme.gutter)
                .padding(.vertical, 12)
            }
            .simultaneousGesture(DragGesture().onChanged { value in
                if value.translation.height > 10 { readingTail = false }
            })
            .onChange(of: lastMessage?.id) { _, _ in
                if readingTail { proxy.scrollTo("transcript-end", anchor: .bottom) }
            }
            .onChange(of: lastMessage?.text) { _, _ in
                if readingTail { proxy.scrollTo("transcript-end", anchor: .bottom) }
            }
            .overlay(alignment: .bottomTrailing) {
                if !readingTail {
                    Button("回到最新") {
                        readingTail = true
                        if reduceMotion { proxy.scrollTo("transcript-end", anchor: .bottom) }
                        else { withAnimation(.easeOut(duration: 0.18)) { proxy.scrollTo("transcript-end", anchor: .bottom) } }
                    }
                    .buttonStyle(FrostButton(role: .secondary))
                    .padding(.trailing, FrostTheme.gutter)
                }
            }
        }
    }

    private func diffPreview(_ row: Projection) -> some View {
        let lines = DiffDocument(row.detail).files.flatMap(\.lines).filter { $0.kind == .addition || $0.kind == .deletion }
        let added = lines.filter { $0.kind == .addition }.count
        let removed = lines.count - added
        return Button { editing = false; sheet = .diff(row) } label: {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text(row.title).lineLimit(1)
                    Spacer()
                    Text("+\(added) / −\(removed)").fixedSize()
                }
                .foregroundStyle(scheme.frost.soft.color)
                .padding(.horizontal, 10).frame(minHeight: 44)
                FrostDivider()
                ForEach(Array(lines.prefix(3))) { line in
                    let added = line.kind == .addition
                    Text("\(added ? "+" : "−") \(line.text)").lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 10).padding(.vertical, 3)
                        .background(added ? scheme.frost.diffAdded.color : scheme.frost.diffRemoved.color)
                }
            }
            .font(.caption.monospaced())
            .background(scheme.frost.sunken.color, in: .rect(cornerRadius: 10))
            .clipShape(.rect(cornerRadius: 10))
        }.buttonStyle(.plain)
    }

    private func outboxRow(_ entry: OutboxEntry) -> some View {
        VStack(alignment: .trailing, spacing: 3) {
            if let text = entry.text {
                Text(text).font(.subheadline).padding(8)
                    .background(scheme.frost.sunken.color, in: .rect(cornerRadius: 8))
            }
            switch entry.status {
            case .pending:
                Button("待发送 · 撤回") { Task { await model.updateOutbox(entry) } }.buttonStyle(FrostButton(role: .chip))
            case .unknown:
                Button("发送结果待核对") { Task { await model.updateOutbox(entry) } }.buttonStyle(FrostButton(role: .chip))
            case .acknowledged:
                Text("宿主机已接收").font(.caption).foregroundStyle(scheme.frost.soft.color)
            case .withdrawn: EmptyView()
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }

    private func stopBar(_ target: HostedID, run: StopTarget) -> some View {
        let state = model.stopStates[run] ?? .idle
        let note: String = switch state {
        case .idle: "正在运行"
        case .sending: "正在发送 Stop 请求…"
        case .requested: "宿主机已接收，等待停止回执"
        case .stopped: "宿主机确认已停止"
        case .unknown: "停止结果待核对"
        case .rejected: "停止请求未获受理"
        }
        return HStack(spacing: 8) {
            if state == .idle { StatusDot(status: .running) }
            Text(note).font(.caption.weight(.medium))
            Spacer(minLength: 0)
            if state == .idle || state == .rejected {
                Button("停止") { Task { await model.stop(thread: target, target: run) } }
                    .buttonStyle(FrostButton(role: .danger))
            }
        }
        .padding(.horizontal, 10).padding(.vertical, 4).frame(minHeight: 48)
        .background(scheme.frost.dangerWash.color, in: .rect(cornerRadius: 10))
    }

    private func composer(_ title: String) -> some View {
        VStack(spacing: 0) {
            FrostDivider()
            VStack(spacing: 2) {
                HStack(spacing: 7) {
                    switch model.engineBinding {
                    case let .empty(engine):
                        Menu {
                            ForEach(model.eligibleEngines) { engine in
                                Button(engine.label) { model.selectEngine(engine) }
                            }
                        } label: {
                            HStack { Text(engine?.label ?? "选择引擎"); FrostIcon(.chevron, size: 10) }
                                .frame(minHeight: 44)
                        }
                        .disabled(model.eligibleEngines.isEmpty)
                    case let .locked(engine):
                        HStack(spacing: 4) { FrostIcon(.lock, size: 12); Text("\(engine.label) · 已锁定") }
                        handoffButton
                    case .readOnly:
                        Text("只读对话"); handoffButton
                    case .unavailable:
                        Text("引擎状态未同步")
                    }
                    Spacer(minLength: 3)
                    if let models = model.engineBinding.engine?.models, !models.isEmpty, isWritable {
                        Menu {
                            ForEach(models, id: \.self) { name in Button(name) { model.selectModel(name) } }
                        } label: {
                            HStack(spacing: 4) {
                                Text(model.selectedModel ?? "选择模型")
                                FrostIcon(.chevron, size: 10)
                            }
                            .frame(minHeight: 44)
                        }
                    }
                }
                .font(.caption).foregroundStyle(scheme.frost.soft.color)
                if isWritable {
                    HStack(spacing: 8) {
                        let placeholder = "给 \(title) 发消息…"
                        TextField(placeholder, text: $model.draft,
                                  prompt: Text(placeholder).foregroundStyle(scheme.frost.muted.color), axis: .vertical)
                            .focused($editing).lineLimit(1...5).font(.subheadline)
                            .frame(minHeight: 44)
                        Button { Task { await model.send() } } label: {
                            FrostIcon(.arrowUp, size: 17).frame(width: 44, height: 44)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                  || model.thread.map { model.sending.contains($0) } == true)
                        .accessibilityLabel("发送")
                    }
                    .padding(.leading, 10).background(scheme.frost.sunken.color, in: .rect(cornerRadius: 12))
                }
            }
            .padding(.horizontal, FrostTheme.gutter).padding(.bottom, 8)
        }
    }

    private var isWritable: Bool {
        if case .readOnly = model.engineBinding { return false }
        return true
    }

    private var handoffButton: some View {
        Button("交接上下文…") { editing = false; model.clearHandoff(); sheet = .handoff }
            .buttonStyle(.plain).frame(minHeight: 44).contentShape(Rectangle())
            .accessibilityIdentifier("handoff")
    }

}

struct WorksiteSheet: View {
    let model: MobileModel
    let host: String
    let showArtifact: (Projection) -> Void
    let showDiff: (Projection) -> Void
    let close: () -> Void
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 0) {
            SheetHeading(title: "工作现场", close: close)
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    Text(model.hostName(host)).font(.caption).foregroundStyle(scheme.frost.soft.color)
                    worksiteSection("Matter", rows: model.state.colleagues.matters.filter { $0.id.host == host })
                    worksiteSection("产物", rows: model.state.conversation.artifacts.filter { $0.id.host == host }, action: showArtifact)
                    worksiteSection("Diff", rows: model.state.conversation.diffs.filter { $0.id.host == host }, action: showDiff)
                    worksiteSection("Routines", rows: model.state.conversation.routines.filter { $0.id.host == host })
                }
                .padding(FrostTheme.gutter)
            }
        }
        .background(scheme.frost.sheet.color)
    }

    private func worksiteSection(_ title: String, rows: [Projection], action: ((Projection) -> Void)? = nil) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title).font(.subheadline.weight(.semibold)).accessibilityAddTraits(.isHeader)
            if rows.isEmpty { Text("暂无记录").font(.caption).foregroundStyle(scheme.frost.soft.color).padding(.vertical, 8) }
            ForEach(rows) { row in
                if let action {
                    Button { action(row) } label: {
                        HStack { Text(row.title); Spacer(); FrostIcon(.arrowRight, size: 13) }
                            .font(.subheadline).frame(minHeight: 44).contentShape(Rectangle())
                    }.buttonStyle(.plain)
                } else {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(row.title).font(.subheadline.weight(.medium))
                        Text(row.detail).font(.caption).foregroundStyle(scheme.frost.soft.color)
                    }
                    .padding(.vertical, 8)
                }
                FrostDivider()
            }
        }
    }
}

struct HandoffSheet: View {
    let model: MobileModel
    let close: () -> Void
    @ViewState private var loading = false
    @ViewState private var error: String?
    @ViewState private var previewTask: Task<Void, Never>?
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 0) {
            SheetHeading(title: "交接上下文…", close: close).disabled(model.handoffBusy)
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    if model.handoff == nil {
                        Text("选择引擎并预览获准携带的上下文，确认后新开对话。")
                            .font(.subheadline)
                        let options = model.eligibleEngines.filter { model.engineBinding.engine?.matchesIdentity($0) != true }
                        ForEach(options) { engine in
                            Button(engine.label) { preview(engine) }.buttonStyle(FrostButton(role: .secondary))
                                .disabled(loading || model.handoffBusy)
                        }
                        if options.isEmpty {
                            Text("当前宿主机尚未同步可交接的引擎。").font(.caption).foregroundStyle(scheme.frost.soft.color)
                        }
                        if loading { ProgressView("正在读取宿主机预览") }
                    }
                    if let error { Text(error).font(.caption).foregroundStyle(scheme.frost.dangerInk.color) }
                    if let handoff = model.handoff {
                        Text(handoff.target.label).font(.headline)
                        Text("\(handoff.preview.utf8.count) / 8192 字节").font(.caption)
                        Text(handoff.preview).font(.subheadline).textSelection(.enabled)
                        if handoff.truncated { Text("宿主机已截断上下文").font(.caption) }
                        if !handoff.omitted.isEmpty {
                            Text("省略 \(handoff.omitted.joined(separator: "、"))").font(.caption)
                        }
                        Button("确认交接并新建对话") {
                            Task { if await model.commitHandoff() { close() } }
                        }
                        .buttonStyle(FrostButton(role: .primary))
                        .disabled(model.handoffBusy)
                        Button("重新选择引擎") { model.clearHandoff() }.buttonStyle(FrostButton(role: .chip))
                            .disabled(model.handoffBusy)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(FrostTheme.gutter)
            }
        }
        .background(scheme.frost.sheet.color)
        .interactiveDismissDisabled(model.handoffBusy)
        .onDisappear { previewTask?.cancel() }
    }

    private func preview(_ engine: EngineOption) {
        loading = true
        error = nil
        previewTask = Task {
            defer { loading = false }
            do { try await model.previewHandoff(to: engine) }
            catch is CancellationError {}
            catch let failure { error = failure.localizedDescription }
        }
    }
}
