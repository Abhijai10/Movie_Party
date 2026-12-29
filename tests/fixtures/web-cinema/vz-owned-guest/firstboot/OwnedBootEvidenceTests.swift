import Foundation

@main struct OwnedBootEvidenceTests {
    static let os = "MPW4_OS_BOOT_OK fedora45 aarch64 kernel=6.18.1-fixture cpus=2 nic=lo"
    static let selinux = "MPW4_STOCK_SELINUX_ENFORCING"
    static let userns = "MPW4_NONROOT_USERNS_OK"
    static let resource = "MPW4_OWNED_RESOURCE OWNED_RESOURCE_ONLY bytes=300 sha256=99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0"
    static let complete = "MPW4_BOOT_PROOF_COMPLETE"

    static func evidence(_ lines: [String], clean: Bool = true,
                         broker: ExchangeResult? = .delivered, overflow: Bool = false) -> OwnedBootEvidence {
        .classify(serial: Data(lines.joined(separator: "\r\n").utf8),
                  cleanStop: clean, resource: broker, overflow: overflow)
    }

    static func main() {
        let all = [os, selinux, userns, resource, complete]
        precondition(evidence(all).accepted)
        print("PASS exact synthetic full firstboot marker set + independent host broker + clean stop")
        let partial = evidence([os,selinux,"MPW4_NONROOT_USERNS_REFUSED"])
        precondition(partial.osBoot && partial.selinux && !partial.userNamespace && !partial.accepted)
        print("PASS real OS/sandbox prerequisite distinction on stock namespace refusal")
        precondition(!evidence(all, broker: nil).accepted && !evidence(all, broker: .refused).accepted)
        precondition(!evidence(all, clean: false).accepted)
        print("PASS guest resource text cannot substitute for host broker or clean stop")
        precondition(!evidence(all + [resource]).accepted &&
                     !evidence(all + ["MPW4_BOOT_REFUSED synthetic"]).accepted)
        precondition(!evidence([os,selinux,userns,resource+"x",complete]).accepted)
        print("PASS duplicate, explicit refusal and altered digest fail closed")
        precondition(!evidence([os, userns, selinux, resource, complete]).accepted)
        precondition(!evidence([os.replacingOccurrences(of:"kernel=",with:"kernel= "),selinux,userns,resource,complete]).accepted)
        print("PASS marker order and kernel identity are exact")
        precondition(!evidence(all, overflow: true).accepted)
        print("PASS serial cap prevents positive result")
        let observedTerminalTail = Data([0x1b,0x5d,0x31,0x30,0x34,0x1b,0x5c])
        let delimited = OwnedBootEvidence.delimitedSerial(observedTerminalTail)
        precondition(delimited.prefix(observedTerminalTail.count) == observedTerminalTail)
        precondition(delimited.last == 0x0a && delimited.count == observedTerminalTail.count + 1)
        print("PASS exact serial framing separates terminal tail from host marker")
    }
}
