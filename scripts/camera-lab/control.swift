// No TCC calls, discovery, windows, real leases or live storefronts.
import Foundation

@MainActor
private final class FakeLease: CameraLease {
    let directory = "fake"
    var state = OBCameraState.waiting
    var starts = 0
    var stops = 0
    func activate(withSupervisor supervisor: OBCameraProcess, game: OBCameraProcess, engine: String) -> Bool {
        precondition(supervisor.pid == 12 && game.pid == 13 && game.microseconds == 34)
        starts += 1
        state = .capturing
        return true
    }
    func stop() { stops += 1; state = .off }
}

@main
struct ControlTests {
    @MainActor static func main() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let locations = obeliskLocations(library: directory.path, bundle: directory.path, home: directory.path)
        precondition(!linuxCameraAvailable(locations: locations))
        precondition(LaunchChoices().cameraKey == nil)
        let device = CameraDevice(name: "Selected", deviceID: "exact")
        let other = CameraDevice(name: "Other", deviceID: "other")
        let supervisor = CameraProcess(pid: 12, uid: 42, seconds: 2, microseconds: 3)
        let game = CameraProcess(pid: 13, uid: 42, seconds: 4, microseconds: 34)
        let offer = CameraLaunch(title: "Synthetic", key: device.id, engine: "fake", supported: true,
                                 supervisor: supervisor, game: nil)
        let cloud = CloudStatus(phase: .idle, decisionId: 0, error: nil, allowedChoices: [])
        for mode in ["disabled", "unsupported", "missing", "denied", "skip", "cancel", "account", "wrong-birth",
                     "stop", "disconnect", "revoke", "finish", "recovered"] {
            var session = GameSessionState(camera: offer, id: mode, game: .steam(appId: 17, accountId: 8),
                                           phase: .preparing, reconnecting: false, cloud: cloud, host: nil,
                                           observed: true, runtimeInstall: nil)
            let sharing = CameraSharing()
            let lease = FakeLease()
            var reads = 0
            var replies: [String?] = []
            func send(_ revoked: Bool = false) {
                sharing.receive(.steam, active: session, revoked: revoked) { control in
                    control.prepare(catalog: {
                        reads += 1
                        if mode == "denied" { return CameraCatalog(state: .denied) }
                        return CameraCatalog(state: .waiting, devices: mode == "missing" ? [other] : [other, device])
                    }, make: { id in
                        precondition(id == device.deviceID)
                        return lease
                    }, present: false) { replies.append($0) }
                }
            }
            if mode == "disabled" { session.camera = nil }
            if mode == "unsupported" { session.camera?.supported = false }
            if mode == "recovered" { session.phase = .running; session.camera?.game = game }
            send()
            if mode == "cancel" { sharing.entries[.steam]?.stop() }
            try await Task.sleep(for: .milliseconds(20))
            if ["disabled", "unsupported", "recovered", "cancel"].contains(mode) {
                precondition(reads == 0 && lease.starts == 0, mode)
                if mode == "unsupported" {
                    session.phase = .running
                    send()
                    precondition(sharing.visible.first?.state == .failed && reads == 0)
                }
            } else if ["missing", "denied"].contains(mode) {
                precondition(replies == [nil] && lease.starts == 0)
            } else {
                let entry = sharing.entries[.steam]!
                entry.decide(mode != "skip")
                try await Task.sleep(for: .milliseconds(20))
                precondition(lease.starts == 0 && reads == 1)
                if mode == "skip" {
                    precondition(replies == [nil] && sharing.visible.isEmpty)
                } else {
                    precondition(replies == ["fake"])
                    session.phase = .running
                    session.camera?.game = game
                    if mode == "account" { session.game = .steam(appId: 17, accountId: 9) }
                    send()
                    send()
                    if mode == "stop" {
                        try await Task.sleep(for: .milliseconds(20))
                        precondition(entry.state == .capturing)
                        entry.stop()
                    }
                    if mode == "disconnect" { session.reconnecting = true }
                    if mode == "finish" { session.phase = .finished }
                    if mode == "wrong-birth" { session.camera?.game?.microseconds = 35 }
                    send(mode == "revoke")
                    session.reconnecting = false
                    session.phase = .running
                    send()
                    precondition(lease.starts == (mode == "account" ? 0 : 1))
                    precondition(lease.stops == 1 && reads == 1 && sharing.visible.isEmpty)
                }
            }
            print("PASS", mode)
        }
    }
}
