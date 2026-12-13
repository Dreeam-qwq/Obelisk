import AppKit
import AVFoundation
import CryptoKit
import Observation

struct CameraDevice: Identifiable, Sendable {
    let name: String
    let deviceID: String
    var id: String { SHA256.hash(data: Data(deviceID.utf8)).map { String(format: "%02x", $0) }.joined() }
}

struct CameraCatalog: Sendable {
    var state: OBCameraState
    var devices: [CameraDevice] = []

    // No prompts from discovery. Only the settings button requests permission.
    static func read() async -> Self {
        await Task.detached {
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .authorized:
                let discovery = AVCaptureDevice.DiscoverySession(
                    deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera],
                    mediaType: .video, position: .unspecified)
                let devices = discovery.devices.filter(\.isConnected).map {
                    CameraDevice(name: $0.localizedName, deviceID: $0.uniqueID)
                }
                return Self(state: devices.isEmpty ? .missing : .waiting, devices: devices)
            case .restricted: return Self(state: .restricted)
            default: return Self(state: .denied)
            }
        }.value
    }
}

extension OBCameraState {
    var message: String {
        switch self {
        case .waiting: L10n.string("ui.camera.waiting")
        case .capturing: L10n.string("ui.camera.capturing")
        case .denied: L10n.string("ui.camera.denied")
        case .restricted: L10n.string("ui.camera.restricted")
        case .missing: L10n.string("ui.camera.missing")
        case .busy: L10n.string("ui.camera.busy")
        case .off: L10n.string("ui.camera.off")
        default: L10n.string("ui.camera.failed")
        }
    }
}

private extension CameraProcess {
    var native: OBCameraProcess {
        OBCameraProcess(pid: Int32(clamping: pid), uid: uid, seconds: seconds, microseconds: microseconds)
    }
}

@MainActor protocol CameraLease: AnyObject {
    var directory: String { get }
    var state: OBCameraState { get }
    func activate(withSupervisor: OBCameraProcess, game: OBCameraProcess, engine: String) -> Bool
    func stop()
}

extension OBCameraSession: CameraLease {}

// Owned by the application, not a detail page. A stopped entry stays as a
// tombstone until the launch ends: repeated snapshots cannot ask again.
@MainActor @Observable
final class CameraSharing {
    static let shared = CameraSharing()
    private(set) var entries: [SessionStorefront: CameraControl] = [:]
    var visible: [CameraControl] { entries.values.filter { $0.state != .off }.sorted { $0.id < $1.id } }

    func receive(_ store: SessionStorefront, active: GameSessionState?, revoked: Bool,
                 prepare: (CameraControl) -> Void) {
        if entries[store]?.id != active?.id || active == nil {
            entries.removeValue(forKey: store)?.stop()
        }
        guard let active else { return }
        guard !revoked, !active.reconnecting, active.observed,
              active.phase == .preparing || active.phase == .running,
              let camera = active.camera else {
            if let entry = entries[store], revoked || active.reconnecting || entry.state == .waiting ||
                entry.state == .capturing || (active.phase != .running && active.phase != .preparing) {
                entry.stop()
            }
            return
        }
        if let entry = entries[store] {
            entry.observe(identity: active.game, launch: camera, running: active.phase == .running)
        } else if active.phase == .preparing || !camera.supported {
            let entry = CameraControl(id: active.id, identity: active.game, launch: camera)
            entries[store] = entry
            prepare(entry)
        }
    }
}

@MainActor @Observable
final class CameraControl: NSObject, Identifiable {
    let id: String
    let identity: GameIdentity
    let launch: CameraLaunch
    private(set) var state: OBCameraState = .waiting
    private var lease: (any CameraLease)?
    private var prompt: NSAlert?
    private var decision: ((Bool) -> Void)?
    private var answer: ((String?) async throws -> Void)?
    private var task: Task<Void, Never>?
    private var admitted: CameraProcess?
    private var ended = false

    init(id: String, identity: GameIdentity, launch: CameraLaunch) {
        self.id = id
        self.identity = identity
        self.launch = launch
    }

    func prepare(catalog: @escaping () async -> CameraCatalog = CameraCatalog.read,
                 make: @escaping (String) -> (any CameraLease)? = { OBCameraSession(deviceID: $0) },
                 present: Bool = true,
                 answer: @escaping (String?) async throws -> Void) {
        guard launch.supported else { state = .failed; return }
        self.answer = answer
        task = Task { [self] in
            guard !ended else { return }
            let choices = await catalog()
            guard !ended else { return }
            guard choices.state == .waiting, let device = choices.devices.first(where: { $0.id == launch.key }) else {
                state = choices.state == .waiting ? .missing : choices.state
                reply(nil)
                return
            }
            decision = { [weak self] allow in
                guard let self, !self.ended else { return }
                if allow { self.lease = make(device.deviceID) }
                if self.lease == nil { self.state = allow ? .failed : .off }
                self.reply(self.lease?.directory)
            }
            guard present else { return }
            // Non-modal so a cancellation, sign-out or timeout dismisses it too.
            let alert = NSAlert()
            alert.messageText = L10n.string("ui.camera.confirm", launch.title, device.name)
            alert.informativeText = L10n.string("ui.camera.scope")
            let skip = alert.addButton(withTitle: L10n.string("ui.camera.skip"))
            let allow = alert.addButton(withTitle: L10n.string("ui.camera.allow"))
            alert.layout()
            skip.target = self
            skip.action = #selector(decline)
            allow.target = self
            allow.action = #selector(approve)
            prompt = alert
            NSApp.activate()
            alert.window.center()
            alert.window.makeKeyAndOrderFront(nil)
        }
    }

    private func reply(_ directory: String?) {
        guard let answer else { return }
        self.answer = nil
        Task {
            do { try await answer(directory) }
            catch { stop() }
        }
    }

    @objc private func decline() { decide(false) }
    @objc private func approve() { decide(true) }

    func decide(_ allowed: Bool) {
        prompt?.window.orderOut(nil)
        prompt = nil
        let reply = decision
        decision = nil
        reply?(allowed)
    }

    func observe(identity: GameIdentity, launch: CameraLaunch, running: Bool) {
        guard !ended else { return }
        var request = launch
        request.game = nil
        guard identity == self.identity, request == self.launch else { stop(); return }
        guard running, launch.supported else { return }
        guard let game = launch.game, let lease else { stop(); return }
        if let admitted {
            if game != admitted { stop() }
            return
        }
        admitted = game
        guard lease.activate(withSupervisor: launch.supervisor.native, game: game.native, engine: launch.engine) else {
            stop()
            state = .failed
            return
        }
        task = Task { [weak self] in
            while !Task.isCancelled, self != nil {
                let status = lease.state
                self?.state = status
                if status != .waiting && status != .capturing { break }
                try? await Task.sleep(for: .milliseconds(200))
            }
        }
    }

    func stop() {
        guard !ended else { return }
        decide(false)
        reply(nil)
        ended = true
        task?.cancel()
        lease?.stop()
        lease = nil
        state = .off
    }
}
