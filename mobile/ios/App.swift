import AVFoundation
import CoreImage
import PhotosUI
import SwiftUI
import VisionKit

private enum HexuColors {
    static let accent = Color(red: 1, green: 0.73, blue: 0.48)
    static let muted = Color(red: 0.72, green: 0.76, blue: 0.87)
    static let navy = Color(red: 13 / 255, green: 20 / 255, blue: 40 / 255)
    static let navyUI = UIColor(red: 13 / 255, green: 20 / 255, blue: 40 / 255, alpha: 1)
    static let surface = Color.white.opacity(0.06)
    static let surfaceInteractive = Color.white.opacity(0.09)
    static let surfacePressed = Color.white.opacity(0.20)
    static let border = Color.white.opacity(0.14)
    static let fieldBorder = muted.opacity(0.28)
    static let divider = muted.opacity(0.25)
    static let success = Color(red: 123 / 255, green: 219 / 255, blue: 173 / 255)
    static let warning = Color(red: 1, green: 0.79, blue: 0.46)
    static let error = Color(red: 1, green: 0.65, blue: 0.62)
}

@main
struct HEXU_UI {
    static func main() {
        NotificationCenter.default.addObserver(
            forName: UIResponder.keyboardWillChangeFrameNotification,
            object: nil,
            queue: .main
        ) { notification in
            guard let window = appWindow(),
                  let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
            else { return }
            if window.rootViewController?.presentedViewController != nil {
                hexu_ui_ios_keyboard_height(0)
                return
            }
            let converted = window.convert(frame, from: nil)
            let overlap = window.bounds.intersection(converted)
            let docked = !overlap.isNull && !overlap.isEmpty && overlap.maxY >= window.bounds.maxY - 1
            let height = docked ? Float(overlap.height) : 0
            hexu_ui_ios_keyboard_height(height)
        }
        NotificationCenter.default.addObserver(
            forName: UIResponder.keyboardWillHideNotification,
            object: nil,
            queue: .main
        ) { _ in hexu_ui_ios_keyboard_height(0) }
        exit(hexu_ui_run_ios())
    }
}

private func appWindow() -> UIWindow? {
    if let active = HexuWindowSceneDelegate.activeWindow {
        return active
    }
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let foreground = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    return foreground?.windows.first(where: \.isKeyWindow) ?? foreground?.windows.first
}

@objc(HexuWindowSceneDelegate)
final class HexuWindowSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private static weak var sceneDelegate: HexuWindowSceneDelegate?
    private static weak var renderView: UIView?

    static var activeWindow: UIWindow? {
        sceneDelegate?.window
    }

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let bootstrap = UIWindow(windowScene: scene)
        let controller = UIViewController()
        controller.view.backgroundColor = HexuColors.navyUI
        bootstrap.rootViewController = controller
        window = bootstrap
        Self.sceneDelegate = self
        bootstrap.makeKeyAndVisible()
        Self.attachIfReady()
    }

    static func setRenderView(_ view: UIView) {
        renderView = view
        attachIfReady()
    }

    private static func attachIfReady() {
        guard let delegate = sceneDelegate, let scene = delegate.window?.windowScene,
              let renderWindow = renderView?.window, delegate.window !== renderWindow else { return }
        delegate.window?.isHidden = true
        renderWindow.backgroundColor = HexuColors.navyUI
        renderWindow.windowScene = scene
        renderWindow.frame = scene.coordinateSpace.bounds
        delegate.window = renderWindow
        renderWindow.makeKeyAndVisible()
        showConnection()
    }
}

@_cdecl("hexu_ui_attach_window")
func attachWindow(_ view: UnsafeMutableRawPointer) {
    let renderView = Unmanaged<UIView>.fromOpaque(view).takeUnretainedValue()
    DispatchQueue.main.async {
        HexuWindowSceneDelegate.setRenderView(renderView)
    }
}

@_cdecl("hexu_ui_ios_log")
func iosLog(_ bytes: UnsafePointer<UInt8>, _ length: Int) {
    guard length > 0 else { return }
    NSLog("%@", String(decoding: UnsafeBufferPointer(start: bytes, count: length), as: UTF8.self))
}

@_cdecl("hexu_ui_ios_safe_area")
func safeArea(_ values: UnsafeMutablePointer<Float>) -> Bool {
    guard let window = appWindow() else { return false }
    let insets = window.safeAreaInsets
    values[0] = Float(insets.top)
    values[1] = Float(insets.left)
    values[2] = Float(insets.bottom)
    values[3] = Float(insets.right)
    return true
}

@_cdecl("hexu_ui_show_connection")
func showConnection() {
    DispatchQueue.main.async {
        guard let root = appWindow()?.rootViewController,
              root.presentedViewController == nil else { return }
        root.view.endEditing(true)
        hexu_ui_ios_keyboard_height(0)
        let controller = UIHostingController(rootView: ConnectionForm())
        controller.overrideUserInterfaceStyle = .dark
        controller.view.backgroundColor = HexuColors.navyUI
        root.present(controller, animated: true)
    }
}

@_cdecl("hexu_ui_read_pasteboard")
func readPasteboard(_ image: Bool, _ length: UnsafeMutablePointer<Int>) -> UnsafeMutablePointer<UInt8>? {
    let data = image ? UIPasteboard.general.image?.pngData() : UIPasteboard.general.string?.data(using: .utf8)
    guard let data, !data.isEmpty, let storage = malloc(data.count) else {
        length.pointee = 0
        return nil
    }
    let bytes = storage.assumingMemoryBound(to: UInt8.self)
    data.copyBytes(to: bytes, count: data.count)
    length.pointee = data.count
    return bytes
}

@_cdecl("hexu_ui_write_pasteboard")
func writePasteboard(_ bytes: UnsafePointer<UInt8>, _ length: Int, _ image: Bool) -> Bool {
    guard length >= 0 else { return false }
    let data = Data(bytes: bytes, count: length)
    if image {
        guard let image = UIImage(data: data) else { return false }
        UIPasteboard.general.image = image
    } else {
        guard let text = String(data: data, encoding: .utf8) else { return false }
        UIPasteboard.general.string = text
    }
    return true
}

private enum ConnectionStatus: Equatable {
    case idle
    case connecting(String)
    case connected(String)
    case reconnecting(String)
    case disconnected(String)

    static func current() -> Self {
        var buffer = [CChar](repeating: 0, count: 512)
        let phase = buffer.withUnsafeMutableBufferPointer { ptr in
            hexu_ui_ios_connection_status(ptr.baseAddress, ptr.count)
        }
        let detail = String(cString: buffer).trimmingCharacters(in: .whitespacesAndNewlines)
        switch phase {
        case 1: return .connecting(detail)
        case 2: return .connected(detail)
        case 3: return .reconnecting(detail)
        case 4: return .disconnected(detail)
        default: return .idle
        }
    }
}

private enum PhotoQRResult {
    case valid(String)
    case invalidQR
    case notFound
    case unreadable
}

private struct ConnectionForm: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @State private var endpoint = UserDefaults.standard.string(forKey: "endpoint") ?? ""
    @State private var password = ""
    @State private var showPassword = false
    @State private var error = ""
    @State private var cameraDenied = false
    @State private var requestingCamera = false
    @State private var scanning = false
    @State private var scannerNotice = ""
    @State private var readingPhoto = false
    @State private var status = ConnectionStatus.current()
    @State private var photo: PhotosPickerItem?
    @FocusState private var focused: Field?

    private enum Field { case address, password }

    private let cameraUnavailableError =
        "Camera unavailable. Allow camera access or paste a pairing link."
    private let cameraDeniedError =
        "Camera access is turned off. Enable it in Settings or paste a pairing link."

    var body: some View {
        let supportsCamera = DataScannerViewController.isSupported
        ScrollView {
            VStack(spacing: 0) {
                headerBanner
                VStack(alignment: .leading, spacing: 20) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Connect to Hexu")
                            .font(.largeTitle.bold()).fontDesign(.rounded)
                            .fixedSize(horizontal: false, vertical: true)
                            .accessibilityAddTraits(.isHeader)
                        Text("Scan a pairing QR code or enter your daemon address.")
                            .font(.subheadline)
                            .foregroundStyle(HexuColors.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }

                    statusBanner

                    HStack(spacing: 12) {
                        if supportsCamera {
                            Button(action: scan) {
                                Label("Scan QR code", systemImage: "qrcode.viewfinder")
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.75)
                                    .frame(maxWidth: .infinity)
                            }
                            .disabled(readingPhoto || requestingCamera)
                            .buttonStyle(PairButton())
                            .accessibilityHint("Opens the camera to scan a Hexu pairing QR code")
                        }
                        PhotosPicker(selection: $photo, matching: .images) {
                            if readingPhoto {
                                if supportsCamera {
                                    ProgressView()
                                        .tint(.white)
                                        .frame(minWidth: 26)
                                } else {
                                    HStack(spacing: 8) {
                                        ProgressView().tint(.white)
                                        Text("Reading QR image…")
                                            .lineLimit(2)
                                            .multilineTextAlignment(.center)
                                    }
                                    .frame(maxWidth: .infinity)
                                }
                            } else if supportsCamera {
                                Image(systemName: "photo").frame(minWidth: 26)
                            } else {
                                Label("Choose QR image", systemImage: "photo")
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.75)
                                    .frame(maxWidth: .infinity)
                            }
                        }
                        .disabled(readingPhoto || requestingCamera)
                        .buttonStyle(PairButton())
                        .accessibilityLabel(readingPhoto ? "Reading QR image" : "Choose QR image")
                        .accessibilityHint("Selects a photo containing a Hexu pairing QR code")
                    }
                    .fixedSize(horizontal: false, vertical: true)

                    HStack(spacing: 14) {
                        HexuColors.divider.frame(height: 1).accessibilityHidden(true)
                        Text("or enter manually")
                            .font(.subheadline)
                            .foregroundStyle(HexuColors.muted)
                            .lineLimit(1)
                            .minimumScaleFactor(0.8)
                            .layoutPriority(1)
                        HexuColors.divider.frame(height: 1).accessibilityHidden(true)
                    }

                    field("Daemon URL or pairing link", icon: "link", id: .address) {
                        TextField(
                            "Daemon URL or pairing link",
                            text: $endpoint,
                            prompt: Text("wss://host/ws").foregroundColor(HexuColors.muted.opacity(0.75))
                        )
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .frame(minHeight: 44)
                        .padding(.trailing, endpoint.isEmpty ? 10 : 0)
                        .focused($focused, equals: .address)
                        .submitLabel(.next)
                        .onSubmit { focused = .password }
                        .accessibilityLabel("Daemon URL or pairing link")
                        if !endpoint.isEmpty {
                            Button {
                                endpoint = ""
                                focused = .address
                            } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .frame(width: 44, height: 44)
                                    .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .foregroundStyle(HexuColors.muted)
                            .accessibilityLabel("Clear address")
                            .accessibilityHint("Clears the entered daemon URL or pairing link")
                        }
                    }

                    field("Password (optional)", icon: "lock", id: .password) {
                        Group {
                            if showPassword {
                                TextField(
                                    "Password (optional)",
                                    text: $password,
                                    prompt: Text("Enter password").foregroundColor(HexuColors.muted.opacity(0.75))
                                )
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                            } else {
                                SecureField(
                                    "Password (optional)",
                                    text: $password,
                                    prompt: Text("Enter password").foregroundColor(HexuColors.muted.opacity(0.75))
                                )
                            }
                        }
                        .frame(minHeight: 44)
                        .focused($focused, equals: .password)
                        .submitLabel(.go)
                        .onSubmit {
                            if address.isEmpty {
                                focused = .address
                            } else {
                                connect()
                            }
                        }
                        .accessibilityLabel("Password (optional)")
                        Button {
                            let wasFocused = focused == .password
                            showPassword.toggle()
                            if wasFocused {
                                DispatchQueue.main.async { focused = .password }
                            }
                        } label: {
                            Image(systemName: showPassword ? "eye.slash" : "eye")
                                .frame(width: 44, height: 44)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(HexuColors.muted)
                        .accessibilityLabel(showPassword ? "Hide password" : "Show password")
                    }

                    if !error.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: "exclamationmark.triangle.fill")
                                    .foregroundStyle(HexuColors.error)
                                    .padding(.top, 2)
                                    .accessibilityHidden(true)
                                Text(error)
                                    .font(.subheadline)
                                    .foregroundStyle(HexuColors.error)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            if cameraDenied, let settingsURL = URL(string: UIApplication.openSettingsURLString) {
                                Button("Open Settings") {
                                    openURL(settingsURL)
                                }
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(HexuColors.accent)
                                .frame(minHeight: 44)
                                .contentShape(Rectangle())
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 14).padding(.vertical, 12)
                        .background(HexuColors.error.opacity(0.14), in: RoundedRectangle(cornerRadius: 12))
                        .overlay(
                            RoundedRectangle(cornerRadius: 12)
                                .stroke(HexuColors.error.opacity(0.32), lineWidth: 1)
                        )
                        .accessibilityElement(children: cameraDenied ? .contain : .combine)
                    } else if address.lowercased().hasPrefix("ws://") {
                        HStack(alignment: .top, spacing: 10) {
                            Image(systemName: "exclamationmark.shield.fill")
                                .foregroundStyle(HexuColors.warning)
                                .padding(.top, 1)
                                .accessibilityHidden(true)
                            Text("Unencrypted connection. Use wss:// outside a trusted network.")
                                .font(.footnote)
                                .foregroundStyle(HexuColors.warning)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 14).padding(.vertical, 10)
                        .background(HexuColors.warning.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))
                        .overlay(
                            RoundedRectangle(cornerRadius: 12)
                                .stroke(HexuColors.warning.opacity(0.28), lineWidth: 1)
                        )
                        .accessibilityElement(children: .combine)
                    }

                    Button("Connect", action: connect)
                        .buttonStyle(PrimaryButton(accent: HexuColors.accent, foreground: HexuColors.navy))
                        .disabled(address.isEmpty)
                        .accessibilityHint("Connects to the entered Hexu daemon or pairing link")
                }
                .padding(.horizontal, 24).padding(.top, 12).padding(.bottom, 24)
                .frame(maxWidth: 580)
            }
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .overlay(alignment: .topTrailing) {
            closeButton
        }
        .background(HexuColors.navy.ignoresSafeArea())
        .foregroundStyle(.white)
        .environment(\.colorScheme, .dark)
        .preferredColorScheme(.dark)
        .tint(HexuColors.accent)
        .onAppear { status = ConnectionStatus.current() }
        .task {
            while !Task.isCancelled {
                let latest = ConnectionStatus.current()
                if latest != status {
                    status = latest
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
        .onChange(of: scenePhase) {
            if scenePhase == .active {
                status = ConnectionStatus.current()
                if cameraDenied && AVCaptureDevice.authorizationStatus(for: .video) == .authorized {
                    cameraDenied = false
                    error = ""
                }
            }
        }
        .onChange(of: endpoint) {
            error = ""
            cameraDenied = false
        }
        .onChange(of: password) {
            error = ""
            cameraDenied = false
        }
        .onChange(of: error) { _, message in
            if !message.isEmpty {
                UIAccessibility.post(notification: .announcement, argument: message)
            }
        }
        .task(id: photo) {
            guard let selected = photo else { return }
            readingPhoto = true
            defer { readingPhoto = false }
            let previousAddress = endpoint
            let data = try? await selected.loadTransferable(type: Data.self)
            let outcome = await Self.readCode(data)
            guard !Task.isCancelled else { return }
            if endpoint == previousAddress {
                switch outcome {
                case .valid(let link):
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    endpoint = link
                    error = ""
                    cameraDenied = false
                    focused = nil
                case .invalidQR:
                    UINotificationFeedbackGenerator().notificationOccurred(.warning)
                    error = "That image does not contain a valid Hexu pairing link."
                case .notFound:
                    UINotificationFeedbackGenerator().notificationOccurred(.warning)
                    error = "No pairing code found. Choose a clearer image or paste a pairing link."
                case .unreadable:
                    UINotificationFeedbackGenerator().notificationOccurred(.warning)
                    error = "Could not read the selected image. Choose another image or paste a pairing link."
                }
            }
            photo = nil
        }
        .sheet(isPresented: $scanning, onDismiss: { scannerNotice = "" }) {
            NavigationStack {
                ZStack(alignment: .bottom) {
                    PairingScanner(
                        validate: { hexu_ui_ios_connection_kind($0) != 0 },
                        onInvalidCode: {
                            let notice = "Not a Hexu pairing QR code. Aim at the pairing code."
                            scannerNotice = notice
                            UIAccessibility.post(notification: .announcement, argument: notice)
                        },
                        onClearInvalid: {
                            scannerNotice = ""
                        }
                    ) { result in
                        scanning = false
                        scannerNotice = ""
                        switch result {
                        case .success(let link):
                            endpoint = link.trimmingCharacters(in: .whitespacesAndNewlines)
                            error = ""
                            cameraDenied = false
                            focused = nil
                        case .failure:
                            error = cameraUnavailableError
                        }
                    }
                    .ignoresSafeArea(edges: .bottom)

                    let invalidNotice = !scannerNotice.isEmpty
                    HStack(spacing: 8) {
                        if invalidNotice {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(HexuColors.warning)
                                .accessibilityHidden(true)
                        }
                        Text(invalidNotice ? scannerNotice : "Point your camera at a Hexu pairing QR code.")
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(.white)
                            .multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
                    .background(
                        HexuColors.navy.opacity(0.88),
                        in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 16, style: .continuous)
                            .stroke(
                                invalidNotice ? HexuColors.warning.opacity(0.6) : HexuColors.border,
                                lineWidth: 1
                            )
                    )
                    .padding(.horizontal, 20)
                    .padding(.bottom, 24)
                    .allowsHitTesting(false)
                    .accessibilityElement(children: .combine)
                }
                .navigationTitle("Scan QR code")
                .navigationBarTitleDisplayMode(.inline)
                .toolbarBackground(HexuColors.navy.opacity(0.92), for: .navigationBar)
                .toolbarBackground(.visible, for: .navigationBar)
                .toolbarColorScheme(.dark, for: .navigationBar)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") {
                            scanning = false
                            scannerNotice = ""
                        }
                        .accessibilityHint("Closes the QR code scanner")
                    }
                }
            }
            .preferredColorScheme(.dark)
            .tint(HexuColors.accent)
        }
    }

    private var headerBanner: some View {
        Image(uiImage: Self.harbor)
            .resizable()
            .interpolation(.none)
            .aspectRatio(360 / 168, contentMode: .fit)
            .frame(maxWidth: 580, maxHeight: 220)
            .overlay(alignment: .bottom) {
                LinearGradient(
                    colors: [.clear, HexuColors.navy],
                    startPoint: .top,
                    endPoint: .bottom
                )
                .frame(height: 28)
            }
            .frame(maxWidth: .infinity)
            .frame(maxWidth: 580)
            .accessibilityHidden(true)
    }

    private var closeButton: some View {
        Button { dismiss() } label: {
            Image(systemName: "xmark")
                .font(.headline)
                .foregroundStyle(.white)
                .frame(width: 34, height: 34)
                .background(HexuColors.navy.opacity(0.84), in: Circle())
                .overlay(Circle().stroke(HexuColors.border, lineWidth: 1))
                .frame(width: 48, height: 48)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.top, 8)
        .padding(.trailing, 10)
        .accessibilityLabel("Close")
        .accessibilityHint("Dismisses the connection screen")
    }

    @ViewBuilder
    private var statusBanner: some View {
        switch status {
        case .idle:
            EmptyView()
        case .connected(let host):
            let message = host.isEmpty ? "Connected to daemon" : "Connected to \(host)"
            statusPill(
                color: HexuColors.success,
                icon: "checkmark.circle.fill",
                text: message,
                busy: false,
                lineLimit: 2,
                truncationMode: .middle
            )
        case .connecting(let target):
            let message = target.isEmpty ? "Connecting to daemon…" : "Connecting to \(target)…"
            statusPill(
                color: HexuColors.warning,
                icon: nil,
                text: message,
                busy: true,
                lineLimit: 2,
                truncationMode: .middle
            )
        case .reconnecting(let target):
            let message = target.isEmpty ? "Reconnecting to daemon…" : "Reconnecting to \(target)…"
            statusPill(
                color: HexuColors.warning,
                icon: nil,
                text: message,
                busy: true,
                lineLimit: 2,
                truncationMode: .middle
            )
        case .disconnected(let reason) where error.isEmpty:
            let message = reason.isEmpty ? "Disconnected from daemon." : reason
            statusPill(
                color: HexuColors.error,
                icon: "exclamationmark.triangle.fill",
                text: message,
                busy: false,
                lineLimit: 3,
                truncationMode: .tail
            )
        case .disconnected:
            EmptyView()
        }
    }

    private func statusPill(
        color: Color,
        icon: String?,
        text: String,
        busy: Bool,
        lineLimit: Int,
        truncationMode: Text.TruncationMode
    ) -> some View {
        HStack(alignment: .center, spacing: 10) {
            if busy {
                ProgressView()
                    .controlSize(.small)
                    .tint(color)
                    .accessibilityHidden(true)
            } else if let icon {
                Image(systemName: icon)
                    .foregroundStyle(color)
                    .accessibilityHidden(true)
            } else {
                Circle()
                    .fill(color)
                    .frame(width: 8, height: 8)
                    .accessibilityHidden(true)
            }
            Text(text)
                .font(.subheadline)
                .foregroundStyle(.white.opacity(0.92))
                .lineLimit(lineLimit)
                .truncationMode(truncationMode)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(color.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(color.opacity(0.28), lineWidth: 1)
        )
        .accessibilityElement(children: .combine)
    }

    private static let harbor = Bundle.main.path(forResource: "harbor", ofType: "png")
        .flatMap(UIImage.init(contentsOfFile:)) ?? UIImage()

    private var address: String { endpoint.trimmingCharacters(in: .whitespacesAndNewlines) }

    private struct PrimaryButton: ButtonStyle {
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        let accent: Color
        let foreground: Color

        func makeBody(configuration: Configuration) -> some View {
            configuration.label
                .font(.headline)
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .frame(maxWidth: .infinity, minHeight: 54)
                .background(
                    accent.opacity(!isEnabled ? 0.50 : (configuration.isPressed ? 0.82 : 1)),
                    in: RoundedRectangle(cornerRadius: 15)
                )
                .foregroundStyle(foreground.opacity(isEnabled ? 1 : 0.72))
                .contentShape(RoundedRectangle(cornerRadius: 15))
                .scaleEffect(!reduceMotion && configuration.isPressed ? 0.99 : 1)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: configuration.isPressed)
        }
    }

    private struct PairButton: ButtonStyle {
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        func makeBody(configuration: Configuration) -> some View {
            configuration.label
                .font(.headline)
                .foregroundStyle(.white.opacity(isEnabled ? 1 : 0.6))
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .frame(minHeight: 54, maxHeight: .infinity)
                .background(
                    configuration.isPressed ? HexuColors.surfacePressed : HexuColors.surfaceInteractive,
                    in: RoundedRectangle(cornerRadius: 15)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 15)
                        .stroke(HexuColors.border, lineWidth: 1)
                )
                .contentShape(RoundedRectangle(cornerRadius: 15))
                .scaleEffect(!reduceMotion && configuration.isPressed ? 0.99 : 1)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: configuration.isPressed)
        }
    }

    private func field<Content: View>(
        _ label: String,
        icon: String,
        id: Field,
        @ViewBuilder input: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(label)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(HexuColors.muted)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityHidden(true)
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .frame(width: 20)
                    .foregroundStyle(focused == id ? HexuColors.accent : HexuColors.muted)
                    .accessibilityHidden(true)
                    .onTapGesture { focused = id }
                input()
            }
            .padding(.leading, 16)
            .padding(.trailing, 6)
            .frame(minHeight: 54)
            .background(HexuColors.surface, in: RoundedRectangle(cornerRadius: 14))
            .overlay {
                RoundedRectangle(cornerRadius: 14)
                    .stroke(
                        focused == id ? HexuColors.accent : HexuColors.fieldBorder,
                        lineWidth: focused == id ? 1.5 : 1
                    )
                    .allowsHitTesting(false)
            }
        }
    }

    nonisolated private static func detectQRPayloads(in image: CIImage, using detector: CIDetector) -> [String] {
        detector.features(in: image)
            .compactMap { ($0 as? CIQRCodeFeature)?.messageString?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    nonisolated private static func readCode(_ data: Data?) async -> PhotoQRResult {
        guard let data,
              let image = CIImage(data: data, options: [.applyOrientationProperty: true])
        else { return .unreadable }
        guard let detector = CIDetector(
            ofType: CIDetectorTypeQRCode,
            context: nil,
            options: [CIDetectorAccuracy: CIDetectorAccuracyHigh]
        ) else { return .notFound }
        let maxDim = max(image.extent.width, image.extent.height)
        var payloads: [String] = []
        if maxDim.isFinite && maxDim > 2400 {
            let scale = 2400 / maxDim
            let scaled = image.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
            payloads = detectQRPayloads(in: scaled, using: detector)
        }
        if payloads.isEmpty {
            payloads = detectQRPayloads(in: image, using: detector)
        }
        guard !payloads.isEmpty else { return .notFound }
        if let valid = payloads.first(where: { hexu_ui_ios_connection_kind($0) != 0 }) {
            return .valid(valid)
        }
        return .invalidQR
    }

    private func scan() {
        guard !requestingCamera, !scanning else { return }
        requestingCamera = true
        Task { @MainActor in
            defer { requestingCamera = false }
            let auth = AVCaptureDevice.authorizationStatus(for: .video)
            if auth == .notDetermined {
                let granted = await AVCaptureDevice.requestAccess(for: .video)
                if !granted {
                    cameraDenied = true
                    error = cameraDeniedError
                    return
                }
            } else if auth == .denied || auth == .restricted {
                cameraDenied = auth == .denied
                error = cameraDenied ? cameraDeniedError : cameraUnavailableError
                return
            }
            guard DataScannerViewController.isAvailable else {
                cameraDenied = false
                error = cameraUnavailableError
                return
            }
            cameraDenied = false
            scannerNotice = ""
            scanning = true
        }
    }

    private func connect() {
        let input = address
        let kind = hexu_ui_ios_connection_kind(input)
        guard kind != 0 else {
            cameraDenied = false
            error = "Enter a WebSocket URL or a valid pairing link."
            return
        }
        if kind == 2 {
            UserDefaults.standard.set(input, forKey: "endpoint")
        }
        hexu_ui_ios_connect(input, password)
        dismiss()
    }
}
