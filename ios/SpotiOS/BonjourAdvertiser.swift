import Foundation

/// Publishes `_spotify-connect._tcp` via Apple's native Bonjour (`NetService`),
/// requiring no special multicast entitlement (works with AltStore / free Apple IDs).
final class BonjourAdvertiser: NSObject, NetServiceDelegate {
    private var service: NetService?

    func start(name: String, port: Int) {
        stop()
        let svc = NetService(
            domain: "local.",
            type: "_spotify-connect._tcp.",
            name: name.isEmpty ? "SpotiOS" : name,
            port: Int32(port)
        )
        let txt: [String: Data] = [
            "VERSION": Data("1.0".utf8),
            "CPath": Data("/".utf8),
            "Stack": Data("SP".utf8),
        ]
        svc.setTXTRecord(NetService.data(fromTXTRecord: txt))
        svc.delegate = self
        svc.publish()
        self.service = svc
    }

    func stop() {
        service?.stop()
        service?.delegate = nil
        service = nil
    }

    func netServiceDidPublish(_ sender: NetService) {
        print("[SpotiOS] Bonjour published \(sender.name) on port \(sender.port)")
    }

    func netService(_ sender: NetService, didNotPublish errorDict: [String: NSNumber]) {
        print("[SpotiOS] Bonjour publish error: \(errorDict)")
    }
}
