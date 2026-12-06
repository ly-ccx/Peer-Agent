import Foundation
import PeerMobileKit
import SwiftUI

typealias AppViewState<Value> = SwiftUI.State<Value>

@main
struct PeerMobileApp: App {
    var body: some Scene {
        WindowGroup { AppRoot() }
    }
}

private struct AppRoot: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var scheme
    @AppStorage("mobile.appearance") private var appearance = "system"
    @AppViewState private var model: MobileModel?
    @AppViewState private var core: NativeCoreBridge?
    @AppViewState private var startupError: String?
    @AppViewState private var showingPairing = false

    var body: some View {
        Group {
            if let model {
                MobileShell(model: model) { showingPairing = true }
                    .sheet(isPresented: $showingPairing) {
                        PairingSheet(model: model, appearance: $appearance) { showingPairing = false }
                            .presentationDetents([.medium, .large])
                    }
            } else if let startupError {
                VStack(spacing: 12) {
                    Text("无法读取 Peer").font(.headline)
                    Text(startupError).font(.subheadline)
                    Button("重试") { Task { await load() } }.frame(minHeight: 44)
                }
                .padding(FrostTheme.gutter)
            } else {
                ProgressView("正在读取本机工作台…")
            }
        }
        .background((scheme == .dark ? FrostTheme.obsidian : FrostTheme.paper).sheet.color.ignoresSafeArea())
        .preferredColorScheme(appearance == "paper" ? .light : appearance == "obsidian" ? .dark : nil)
        .task { await load() }
        .task(id: PollingKey(coreReady: core != nil, phase: scenePhase)) {
            guard scenePhase == .active, let core, let model else { return }
            await withTaskGroup(of: Void.self) { tasks in
                tasks.addTask {
                    while !Task.isCancelled {
                        await core.refreshHosts()
                        await model.refresh()
                        do { try await Task.sleep(for: .seconds(3)) } catch { return }
                    }
                }
                tasks.addTask {
                    var revision: UInt64?
                    while !Task.isCancelled {
                        do {
                            revision = try await core.nextRevision(after: revision)
                            await model.refresh()
                        } catch { return }
                    }
                }
            }
        }
    }

    private struct PollingKey: Equatable {
        let coreReady: Bool
        let phase: ScenePhase
    }

    private func load() async {
        guard model == nil else { return }
        startupError = nil
        do {
            let bridge = try await NativeCoreBridge.load()
            let model = MobileModel(bridge: bridge, defaults: .standard)
            await model.refresh()
            self.model = model
            core = bridge
        } catch is CancellationError {
        } catch { startupError = error.localizedDescription }
    }
}
