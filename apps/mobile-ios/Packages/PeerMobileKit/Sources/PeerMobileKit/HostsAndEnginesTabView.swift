import SwiftUI

public struct HostsAndEnginesTabView: View {
    let model: MobileModel
    let openPairing: () -> Void
    @ViewState private var revoking: HostStatus?
    @ViewState private var runningHostActions: Set<String> = []
    @Environment(\.colorScheme) private var scheme

    public var body: some View {
        VStack(spacing: 0) {
            ScreenHeader(title: "宿主机与引擎") {
                Button(action: openPairing) {
                    HStack(spacing: 5) {
                        FrostIcon(.plus, size: 13)
                        Text("扫码配对")
                    }
                }
                .buttonStyle(FrostButton(role: .chip))
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if model.state.hosts.hosts.isEmpty {
                        Text("配对宿主机后查看通道、引擎与用量。")
                            .font(.subheadline).foregroundStyle(scheme.frost.soft.color)
                    }
                    ForEach(model.state.hosts.hosts) { host in hostDetails(host) }
                    if model.state.hosts.hosts.count > 1 {
                        VStack(spacing: 0) {
                            Text("全部宿主机").font(.subheadline.weight(.semibold)).frame(maxWidth: .infinity, alignment: .leading)
                            ledger(model.state.hosts.ledger)
                        }
                    }
                }
                .padding(.horizontal, FrostTheme.gutter)
                .padding(.vertical, 12)
            }
            .refreshable { await model.refresh() }
        }
        .confirmationDialog("吊销这台设备的宿主机授权？", isPresented: Binding(
            get: { revoking != nil }, set: { if !$0 { revoking = nil } }), presenting: revoking) { host in
            Button("吊销授权", role: .destructive) { Task { await model.revoke(host.id) } }
            Button("取消", role: .cancel) {}
        } message: { host in Text(host.name) }
    }

    private func hostDetails(_ host: HostStatus) -> some View {
        let theme = scheme.frost
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                FrostIcon(.scan, size: 27).frame(width: 46, height: 46)
                    .background(theme.sheet.color, in: .rect(cornerRadius: 7))
                VStack(alignment: .leading, spacing: 4) {
                    Text(host.name).font(.subheadline.weight(.semibold))
                    HStack(spacing: 6) {
                        StatusDot(status: host.link == nil ? .idle : .running)
                        Text(host.link?.rawValue ?? "未同步")
                        if let latency = host.latencyMS { Text("\(latency) ms") }
                    }
                    .font(.caption).foregroundStyle(theme.soft.color)
                    if let diagnostic = host.diagnostic {
                        Text(diagnostic).font(.caption2).foregroundStyle(theme.muted.color)
                    }
                    if let lastSync = host.lastSync {
                        HStack(spacing: 3) {
                            Text("上次同步")
                            Text(lastSync, style: .relative)
                        }.font(.caption2).foregroundStyle(theme.muted.color)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(11)
            .background(theme.sunken.color, in: .rect(cornerRadius: 11))
            VStack(spacing: 0) {
                if let cpu = host.cpu { row("CPU", cpu) }
                if let rss = host.rss { row("RSS", rss) }
                if let processes = host.processes { row("受管进程", String(processes)) }
                ForEach(model.state.hosts.engines.filter { $0.id.host == host.id }) { engine in
                    row(engine.title, engine.detail, dot: engine.status)
                }
                if let entries = model.state.hosts.hostLedgers[host.id] { ledger(entries) }
            }
            Button {
                runningHostActions.insert(host.id)
                Task {
                    await model.releaseIdle(host.id)
                    runningHostActions.remove(host.id)
                }
            } label: {
                Text("释放空闲 CLI 进程").frame(maxWidth: .infinity)
            }
            .buttonStyle(FrostButton(role: .secondary))
            .disabled(host.link == nil || runningHostActions.contains(host.id))
            if let device = host.deviceID {
                DisclosureGroup("已配对设备") {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("本机 · \(device)").font(.caption.monospaced()).textSelection(.enabled)
                        Button("吊销授权", role: .destructive) { revoking = host }
                            .buttonStyle(FrostButton(role: .chip))
                            .disabled(host.link == nil)
                    }
                    .padding(.vertical, 4)
                }.font(.subheadline)
            }
        }
    }

    private func ledger(_ ledger: Ledger) -> some View {
        VStack(spacing: 0) {
            if !ledger.actual.isEmpty {
                row("今日 API 实耗（分币种）", ledger.actual.map(\.displayedAmount).joined(separator: " · "))
            }
            if !ledger.subscription.isEmpty {
                row("订阅折算参考", ledger.subscription.map { "≈ \($0.displayedAmount)" }.joined(separator: " · "))
            }
        }
    }

    private func row(_ name: String, _ value: String, dot: WorkStatus? = nil) -> some View {
        VStack(spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(name).foregroundStyle(scheme.frost.soft.color)
                Spacer(minLength: 2)
                if let dot { StatusDot(status: dot) }
                Text(value).multilineTextAlignment(.trailing)
            }
            .font(.subheadline)
            .padding(.vertical, 8)
            FrostDivider()
        }
    }
}
