import Foundation

struct OwnedBootEvidence: Equatable {
    let osBoot: Bool
    let selinux: Bool
    let userNamespace: Bool
    let guestResource: Bool
    let hostResource: Bool
    let complete: Bool
    let cleanStop: Bool
    let serialBound: Bool

    var accepted: Bool {
        osBoot && selinux && userNamespace && guestResource && hostResource &&
        complete && cleanStop && serialBound
    }

    static func delimitedSerial(_ serial: Data) -> Data {
        var result = serial
        result.append(0x0a)
        return result
    }

    static func classify(serial: Data, cleanStop: Bool, resource: ExchangeResult?,
                         overflow: Bool) -> Self {
        let lines = String(decoding: serial, as: UTF8.self).split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
        func exactly(_ x: String) -> Bool { lines.filter { $0 == x }.count == 1 }
        let osMatches = lines.indices.filter {
            lines[$0].range(of: #"^MPW4_OS_BOOT_OK fedora45 aarch64 kernel=[a-zA-Z0-9._+-]+ cpus=2 nic=lo$"#,
                            options: .regularExpression) != nil
        }
        let os = osMatches.count == 1
        let ordered = ["MPW4_STOCK_SELINUX_ENFORCING", "MPW4_NONROOT_USERNS_OK",
                       "MPW4_OWNED_RESOURCE OWNED_RESOURCE_ONLY bytes=300 sha256=99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0",
                       "MPW4_BOOT_PROOF_COMPLETE"]
        let markerIndices = ordered.compactMap { lines.firstIndex(of: $0) }
        let indices = osMatches + markerIndices
        let inOrder = os && markerIndices.count == ordered.count &&
            zip(indices, indices.dropFirst()).allSatisfy { $0 < $1 }
        // Positive markers alone are insufficient if any fixture refusal,
        // duplicate, or independently observed runtime failure exists.
        let refused = lines.contains {
            $0.hasPrefix("MPW4_BOOT_REFUSED") || $0 == "MPW4_NONROOT_USERNS_REFUSED" ||
            $0 == "MPW4_OWNED_SERIAL_UNAVAILABLE"
        }
        return Self(osBoot: os, selinux: exactly("MPW4_STOCK_SELINUX_ENFORCING"),
                    userNamespace: exactly("MPW4_NONROOT_USERNS_OK") && !refused,
                    guestResource: exactly("MPW4_OWNED_RESOURCE OWNED_RESOURCE_ONLY bytes=300 sha256=99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0"),
                    hostResource: resource == .delivered,
                    complete: exactly("MPW4_BOOT_PROOF_COMPLETE") && !refused && inOrder,
                    cleanStop: cleanStop, serialBound: !overflow && serial.count <= 1_048_576)
    }
}
