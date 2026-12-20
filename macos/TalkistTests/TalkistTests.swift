import CryptoKit
import XCTest
@testable import Talkist

final class TalkistTests: XCTestCase {
    func testShortcutParseAndDisplay() {
        XCTAssertEqual(Shortcut.parse("F9")?.displayText, "F9")
        XCTAssertEqual(Shortcut.parse("CapsLock")?.displayText, "Caps Lock")
        XCTAssertEqual(Shortcut.parse("RightOption")?.displayText, "Right Option")
        XCTAssertEqual(Shortcut.parse("Ctrl+Shift+Space")?.displayText, "Control+Shift+Space")
        XCTAssertNil(Shortcut.parse("NotARealKey"))
    }

    func testMinisignVerifiesValidAndRejectsTampered() throws {
        let priv = Curve25519.Signing.PrivateKey()
        let keyID = Data([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08])
        var pubBlob = Data([0x45, 0x64]) // "Ed"
        pubBlob.append(keyID)
        pubBlob.append(priv.publicKey.rawRepresentation)
        let pubB64 = pubBlob.base64EncodedString()

        let msg = Data("{\"version\":\"1.2.0\"}".utf8)
        let sigRaw = try priv.signature(for: msg)
        var sigBlob = Data([0x45, 0x64]) // "Ed"
        sigBlob.append(keyID)
        sigBlob.append(sigRaw)
        let sigText = "untrusted comment: test\n\(sigBlob.base64EncodedString())\n"

        XCTAssertTrue(Minisign.verify(message: msg, signatureText: sigText, publicKey: pubB64))
        XCTAssertFalse(Minisign.verify(message: Data("tampered".utf8), signatureText: sigText, publicKey: pubB64))
        XCTAssertFalse(Minisign.verify(message: msg, signatureText: "invalid", publicKey: pubB64))
    }

    func testUpdaterSemverComparison() {
        XCTAssertTrue(Updater.isNewer("1.0.1", than: "1.0.0"))
        XCTAssertTrue(Updater.isNewer("1.10.0", than: "1.2.9"))
        XCTAssertFalse(Updater.isNewer("1.0.0", than: "1.0.0"))
        XCTAssertFalse(Updater.isNewer("0.9.9", than: "1.0.0"))
    }

    func testUtteranceQueueFifoAndBound() {
        let q = UtteranceQueue<Int>(capacity: 2)
        XCTAssertTrue(q.enqueue(1))
        XCTAssertTrue(q.enqueue(2))
        XCTAssertFalse(q.enqueue(3))
        XCTAssertEqual(q.dequeue(), 1)
        XCTAssertTrue(q.enqueue(3))
        XCTAssertEqual(q.dequeue(), 2)
        XCTAssertEqual(q.dequeue(), 3)
    }

    func testTrayStatusHysteresis() {
        let t0 = Date(timeIntervalSince1970: 1_000)
        var sm = TrayStatusHysteresis()

        // Fast recognition (<150 ms) never flickers to .transcribing.
        XCTAssertEqual(sm.onStatus(.recording, now: t0), .recording)
        XCTAssertNil(sm.onStatus(.transcribing, now: t0.addingTimeInterval(0.1)))
        XCTAssertEqual(sm.onStatus(.idle, now: t0.addingTimeInterval(0.18)), .idle)
        XCTAssertNil(sm.nextDeadline)

        // Slow recognition holds .transcribing for at least 400 ms.
        XCTAssertNil(sm.onStatus(.transcribing, now: t0.addingTimeInterval(1.0)))
        let shownAt = t0.addingTimeInterval(1.15)
        XCTAssertEqual(sm.onTimeout(now: shownAt), .transcribing)
        XCTAssertNil(sm.onStatus(.idle, now: shownAt.addingTimeInterval(0.1)))
        XCTAssertNotNil(sm.nextDeadline)
        XCTAssertEqual(sm.onTimeout(now: shownAt.addingTimeInterval(0.4)), .idle)
    }

    func testModelSourceRequiresChecksumForCustomURL() throws {
        XCTAssertThrowsError(
            try ModelStore.resolveSource(customURL: "https://example.com/m.tar.bz2", customSHA: nil)
        ) { err in
            XCTAssertEqual(err as? ModelError, .missingChecksum)
        }
        let custom = try ModelStore.resolveSource(
            customURL: "https://example.com/m.tar.bz2",
            customSHA: "ABCDEF"
        )
        XCTAssertEqual(custom.url, "https://example.com/m.tar.bz2")
        XCTAssertEqual(custom.sha256, "abcdef")

        let def = try ModelStore.resolveSource(customURL: nil, customSHA: nil)
        XCTAssertEqual(def.url, ModelStore.modelURL)
        XCTAssertEqual(def.sha256, ModelStore.modelSHA256)
    }

    func testContentRangeParsing() {
        XCTAssertEqual(ModelStore.parseContentRangeTotal("bytes 100-199/500"), 500)
        XCTAssertNil(ModelStore.parseContentRangeTotal("bytes 0-10/*"))
        XCTAssertNil(ModelStore.parseContentRangeTotal(nil))
    }
}
