import PeerMobileKit
import SwiftUI
import VisionKit

struct PairingSheet: View {
    let model: MobileModel
    @Binding var appearance: String
    let close: () -> Void

    @AppViewState private var input = ""
    @AppViewState private var fingerprint = ""
    @AppViewState private var camera = false
    @AppViewState private var busy = false
    @AppViewState private var problem: String?
    @AppViewState private var activity: Task<Void, Never>?
    @Environment(\.colorScheme) private var scheme

    private var theme: FrostTheme { scheme == .dark ? .obsidian : .paper }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("配对宿主机").font(.headline)
                Spacer()
                Button(action: close) { FrostIcon(.close).frame(width: 44, height: 44) }
                    .buttonStyle(.plain).accessibilityLabel("关闭")
            }
            .padding(.horizontal, FrostTheme.gutter)
            Rectangle().fill(theme.stroke).frame(height: FrostTheme.hairline)
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    if let pairing = model.pairing {
                        Text(pairing.hostName).font(.headline)
                        Text(pairing.link.rawValue).font(.caption).foregroundStyle(theme.soft.color)
                        Text("在宿主机核对这组安全指纹，并输入宿主机显示的六位数字。").font(.subheadline)
                        Text(pairing.fingerprint).font(.title.monospacedDigit()).accessibilityLabel("本机安全指纹 \(pairing.fingerprint)")
                        TextField("宿主机的安全指纹", text: $fingerprint)
                            .keyboardType(.numberPad)
                            .textFieldStyle(.plain)
                            .padding(.horizontal, 10).frame(minHeight: 44)
                            .background(theme.sunken.color, in: .rect(cornerRadius: 8))
                        button("双方指纹一致，确认配对", primary: true) {
                            let digits = fingerprint
                            perform {
                                try await model.confirmPairing(pairing, fingerprint: digits)
                                close()
                            }
                        }.disabled(busy || fingerprint.utf8.count != 6)
                    } else {
                        Text("扫描宿主机的一次性二维码，或粘贴配对链接。").font(.subheadline)
                        if DataScannerViewController.isSupported && DataScannerViewController.isAvailable {
                            button("扫描二维码", primary: true) { camera = true }.disabled(busy)
                        }
                        SecureField("peer://pair/…", text: $input)
                            .textContentType(nil).autocorrectionDisabled().textInputAutocapitalization(.never)
                            .padding(.horizontal, 10).frame(minHeight: 44)
                            .background(theme.sunken.color, in: .rect(cornerRadius: 8))
                        button("连接宿主机", primary: false) { begin(input) }
                            .disabled(busy || input.isEmpty)
                    }
                    if busy { ProgressView(model.pairing == nil ? "正在验证配对凭据…" : "等待宿主机确认…") }
                    if let problem { Text(problem).font(.caption).foregroundStyle(theme.dangerInk.color) }
                    Picker("外观", selection: $appearance) {
                        Text("跟随系统").tag("system")
                        Text("Paper").tag("paper")
                        Text("Obsidian").tag("obsidian")
                    }
                    .pickerStyle(.menu).frame(minHeight: 44)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(FrostTheme.gutter)
            }
        }
        .background(theme.sheet.color.ignoresSafeArea())
        .foregroundStyle(theme.ink.color)
        .tint(theme.ink.color)
        .sheet(isPresented: $camera) {
            VStack(spacing: 0) {
                HStack {
                    Text("扫码配对").font(.headline)
                    Spacer()
                    Button("关闭") { camera = false }.frame(minHeight: 44)
                }.padding(.horizontal, FrostTheme.gutter)
                PairingScanner { result in
                    camera = false
                    switch result {
                    case let .success(uri): begin(uri)
                    case let .failure(error): problem = error.localizedDescription
                    }
                }
            }
        }
        .onDisappear {
            activity?.cancel()
            Task { await model.cancelPairing() }
        }
    }

    private func begin(_ uri: String) {
        input = ""
        fingerprint = ""
        perform { _ = try await model.beginPairing(uri) }
    }

    private func perform(_ action: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        problem = nil
        activity = Task {
            defer { busy = false }
            do { try await action() }
            catch is CancellationError {}
            catch { problem = error.localizedDescription }
        }
    }

    private func button(_ title: String, primary: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.subheadline.weight(.semibold)).frame(maxWidth: .infinity, minHeight: 44)
                .background(primary ? theme.keycap.color : theme.sunken.color, in: .rect(cornerRadius: 8))
                .foregroundStyle(primary ? theme.keycapInk.color : theme.ink.color)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

private struct PairingScanner: UIViewControllerRepresentable {
    let read: @MainActor (Result<String, Error>) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(read: read) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                                 recognizesMultipleItems: false, isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        Task { @MainActor in
            do { try scanner.startScanning() }
            catch { context.coordinator.fail() }
        }
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let read: @MainActor (Result<String, Error>) -> Void
        private var consumed = false

        init(read: @escaping @MainActor (Result<String, Error>) -> Void) { self.read = read }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            guard !consumed else { return }
            for item in items {
                guard case let .barcode(barcode) = item, let payload = barcode.payloadStringValue,
                      payload.hasPrefix("peer://pair/") else { continue }
                consumed = true
                scanner.stopScanning()
                read(.success(payload))
                return
            }
        }

        func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            fail()
        }

        func fail() {
            guard !consumed else { return }
            consumed = true
            read(.failure(MobileFailure.featureUnavailable))
        }
    }
}
