import CryptoKit
import Foundation

struct UpdateManifest: Codable {
    let version: String
    let package: String
    let architecture: String
    let url: String
    let size: Int
    let sha256: String
}

/// Opt-in updater: checks a minisign-verified `update-mac.json` manifest once a
/// day and exposes a manual "Update to X.Y.Z" row in the tray menu. Installing
/// verifies SHA-256 + size + Team-ID-pinned `codesign` before swapping the
/// bundle and relaunching.
final class Updater {
    static let manifestURL = "https://github.com/danieldelaney/talkist/releases/latest/download/update-mac.json"
    static let signatureURL = "https://github.com/danieldelaney/talkist/releases/latest/download/update-mac.json.minisig"
    static let teamRequirement = "anchor apple generic and certificate leaf[subject.OU] = \"367XU828P7\""

    private(set) var available: UpdateManifest?
    private let lock = NSLock()

    func currentVersion() -> String {
        (Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String) ?? "0.0.0"
    }

    func startChecks(onAvailable: @escaping (UpdateManifest) -> Void) {
        Thread.detachNewThread { [weak self] in
            while true {
                if let self, let update = self.check() {
                    self.lock.lock()
                    self.available = update
                    self.lock.unlock()
                    DispatchQueue.main.async { onAvailable(update) }
                }
                Thread.sleep(forTimeInterval: 24 * 60 * 60)
            }
        }
    }

    func check() -> UpdateManifest? {
        let overrideURL = ProcessInfo.processInfo.environment["TALKIST_UPDATE_MANIFEST_URL"]
        let manifestURL = (overrideURL?.isEmpty == false) ? overrideURL! : Self.manifestURL
        let signatureURL = (overrideURL?.isEmpty == false) ? (overrideURL! + ".minisig") : Self.signatureURL
        guard let manifestBytes = fetchSmall(manifestURL, limit: 64 * 1024),
              let sigText = fetchSmall(signatureURL, limit: 16 * 1024).map({ String(decoding: $0, as: UTF8.self) }) else {
            return nil
        }
        guard Minisign.verify(message: manifestBytes, signatureText: sigText) else {
            logStderr("update signature failed")
            return nil
        }
        guard let manifest = try? JSONDecoder().decode(UpdateManifest.self, from: manifestBytes) else {
            logStderr("update manifest is malformed")
            return nil
        }
        guard manifest.package == "talkist", manifest.architecture == "arm64" else {
            logStderr("update manifest targets another package")
            return nil
        }
        guard manifest.url.hasPrefix("https://github.com/danieldelaney/talkist/releases/download/") else {
            logStderr("update manifest has an unexpected URL")
            return nil
        }
        guard Self.isNewer(manifest.version, than: currentVersion()) else { return nil }
        return manifest
    }

    func downloadAndInstall(
        manifest: UpdateManifest,
        onProgress: @escaping (Int) -> Void,
        onStage: @escaping (String) -> Void,
        onError: @escaping (String) -> Void
    ) {
        Thread.detachNewThread { [weak self] in
            guard let self else { return }
            do {
                try self.install(manifest: manifest, onProgress: onProgress, onStage: onStage)
            } catch {
                DispatchQueue.main.async { onError(error.localizedDescription) }
            }
        }
    }

    private func install(
        manifest: UpdateManifest,
        onProgress: @escaping (Int) -> Void,
        onStage: @escaping (String) -> Void
    ) throws {
        let dir = Paths.cacheDir
        let zip = dir.appendingPathComponent("Talkist_\(manifest.version)_arm64.zip")

        DispatchQueue.main.async { onProgress(0) }
        let delegate = DownloadDelegate { pct in
            DispatchQueue.main.async { onProgress(pct) }
        } onComplete: { _ in }
        let session = URLSession(configuration: .default, delegate: delegate, delegateQueue: nil)
        let sem = DispatchSemaphore(value: 0)
        var outcome: Result<URL, Error>!
        delegate.completion = { result in
            outcome = result
            sem.signal()
        }
        let task = session.downloadTask(with: URL(string: manifest.url)!)
        task.resume()
        sem.wait()
        session.finishTasksAndInvalidate()
        let localURL = try outcome.get()
        try? FileManager.default.removeItem(at: zip)
        try FileManager.default.moveItem(at: localURL, to: zip)

        let actualSize = (try? FileManager.default.attributesOfItem(atPath: zip.path)[.size] as? Int) ?? 0
        let actualSHA = try ModelStore.sha256File(at: zip)
        guard actualSize == manifest.size, actualSHA == manifest.sha256 else {
            try? FileManager.default.removeItem(at: zip)
            throw NSError(domain: "talkist", code: 1, userInfo: [NSLocalizedDescriptionKey: "downloaded update failed verification"])
        }

        DispatchQueue.main.async { onStage("Installing…") }
        let extractDir = dir.appendingPathComponent("update-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: extractDir, withIntermediateDirectories: true)
        let ditto = Process()
        ditto.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
        ditto.arguments = ["-x", "-k", zip.path, extractDir.path]
        try ditto.run()
        ditto.waitUntilExit()
        guard ditto.terminationStatus == 0 else {
            throw NSError(domain: "talkist", code: 2, userInfo: [NSLocalizedDescriptionKey: "update extraction failed"])
        }
        let newApp = extractDir.appendingPathComponent("Talkist.app")
        guard FileManager.default.fileExists(atPath: newApp.path),
              bundleVersion(at: newApp) == manifest.version else {
            try? FileManager.default.removeItem(at: extractDir)
            throw NSError(domain: "talkist", code: 3, userInfo: [NSLocalizedDescriptionKey: "update has incorrect version"])
        }
        let cs = Process()
        cs.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        cs.arguments = ["--verify", "--deep", "--strict", "-R", Self.teamRequirement, newApp.path]
        try cs.run()
        cs.waitUntilExit()
        guard cs.terminationStatus == 0 else {
            try? FileManager.default.removeItem(at: extractDir)
            throw NSError(domain: "talkist", code: 4, userInfo: [NSLocalizedDescriptionKey: "update failed its signature check"])
        }
        let appPath = Bundle.main.bundlePath
        if appPath.contains("/AppTranslocation/") || appPath.hasPrefix("/Volumes/") {
            try? FileManager.default.removeItem(at: extractDir)
            try? FileManager.default.removeItem(at: zip)
            throw NSError(domain: "talkist", code: 5, userInfo: [NSLocalizedDescriptionKey: "Move Talkist to Applications before updating."])
        }
        let parentDir = URL(fileURLWithPath: appPath).deletingLastPathComponent().path
        let canWriteInPlace = FileManager.default.isWritableFile(atPath: parentDir)
            && FileManager.default.isWritableFile(atPath: appPath)
        if canWriteInPlace {
            DispatchQueue.main.async { onStage("Restarting…") }
            AppRelaunch.relaunch(replacing: newApp.path, cleanupPaths: [extractDir.path, zip.path])
        } else {
            try AppRelaunch.replaceWithAdminPrivileges(
                newPath: newApp.path,
                targetPath: appPath,
                cleanupPaths: [extractDir.path, zip.path]
            )
            DispatchQueue.main.async { onStage("Restarting…") }
            AppRelaunch.relaunch(replacing: nil)
        }
    }

    private func bundleVersion(at url: URL) -> String? {
        let info = Bundle(url: url)?.infoDictionary
        return info?["CFBundleShortVersionString"] as? String
    }

    private func fetchSmall(_ url: String, limit: Int) -> Data? {
        guard let url = URL(string: url) else { return nil }
        var request = URLRequest(url: url)
        request.timeoutInterval = 10
        let sem = DispatchSemaphore(value: 0)
        var data: Data?
        var error: Error?
        let task = URLSession.shared.dataTask(with: request) { d, r, e in
            if let e { error = e }
            if let http = r as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                data = nil
            } else {
                data = d
            }
            sem.signal()
        }
        task.resume()
        sem.wait()
        if error != nil { return nil }
        guard let data, data.count <= limit else { return nil }
        return data
    }

    static func isNewer(_ a: String, than b: String) -> Bool {
        func parts(_ v: String) -> [Int] {
            v.split(separator: ".").map { Int($0.prefix { $0.isNumber }) ?? 0 }
        }
        let aParts = parts(a), bParts = parts(b)
        for i in 0..<max(aParts.count, bParts.count) {
            let av = i < aParts.count ? aParts[i] : 0
            let bv = i < bParts.count ? bParts[i] : 0
            if av != bv { return av > bv }
        }
        return false
    }
}

enum AppRelaunch {
    private static func shellQuote(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    private static func appleScriptEscape(_ s: String) -> String {
        s.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
    }

    static func replaceWithAdminPrivileges(
        newPath: String,
        targetPath: String,
        cleanupPaths: [String] = []
    ) throws {
        let src = shellQuote(newPath)
        let dst = shellQuote(targetPath)
        let incoming = shellQuote(targetPath + ".incoming")
        var cmd = "mv \(src) \(incoming) && rm -rf \(dst) && mv \(incoming) \(dst)"
        for path in cleanupPaths {
            cmd += "; rm -rf \(shellQuote(path))"
        }
        let script = "do shell script \"\(appleScriptEscape(cmd))\" with administrator privileges"
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        task.arguments = ["-e", script]
        try task.run()
        task.waitUntilExit()
        guard task.terminationStatus == 0 else {
            throw NSError(
                domain: "talkist",
                code: 6,
                userInfo: [NSLocalizedDescriptionKey: "Administrator permission is required to update Talkist."]
            )
        }
    }

    static func relaunch(replacing newPath: String?, cleanupPaths: [String] = []) {
        let app = Bundle.main.bundlePath
        let qApp = shellQuote(app)
        var script = "sleep 1\n"
        if let newPath {
            let qNew = shellQuote(newPath)
            let qIncoming = shellQuote(app + ".incoming")
            script += """
            if mv \(qNew) \(qIncoming) 2>/dev/null; then
                rm -rf \(qApp)
                mv \(qIncoming) \(qApp)
            fi
            """
        }
        for path in cleanupPaths {
            script += "\nrm -rf \(shellQuote(path))"
        }
        script += "\nopen \(qApp)\n"
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/bin/sh")
        task.arguments = ["-c", script]
        try? task.run()
        exit(0)
    }
}
