import CryptoKit
import Foundation

enum ModelError: LocalizedError, Equatable {
    case missingChecksum
    case checksum
    case incomplete
    case extraction
    case missingFiles

    var errorDescription: String? {
        switch self {
        case .missingChecksum: return "PARAKEET_MODEL_SHA256 must be set when PARAKEET_MODEL_URL is set"
        case .checksum: return "downloaded model failed its checksum"
        case .incomplete: return "download incomplete"
        case .extraction: return "model extraction failed"
        case .missingFiles: return "archive did not contain the expected model files"
        }
    }
}

enum ModelStore {
    static let modelURL = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2"
    static let modelSHA256 = "1495e91b59d7fc53ddca91f3431758ec99f8fa253fdb0e1e851be0f72b14b0f9"
    private static let maxAttempts = 3

    static func isReady(at dir: URL) -> Bool {
        hasSize(dir, "encoder.int8.onnx", 500 * 1024 * 1024)
            && hasSize(dir, "decoder.int8.onnx", 1024 * 1024)
            && hasSize(dir, "joiner.int8.onnx", 512 * 1024)
            && hasSize(dir, "tokens.txt", 1024)
    }

    /// Resolve the model download URL and mandatory SHA-256 digest.
    static func resolveSource(customURL: String?, customSHA: String?) throws -> (url: String, sha256: String) {
        let trimmedURL = customURL?.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedSHA = customSHA?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let url = trimmedURL, !url.isEmpty {
            guard let sha = trimmedSHA, !sha.isEmpty else {
                throw ModelError.missingChecksum
            }
            return (url, sha.lowercased())
        }
        let sha = (trimmedSHA?.isEmpty == false) ? trimmedSHA!.lowercased() : modelSHA256
        return (modelURL, sha)
    }

    /// Downloads (with HTTP Range resume & retries), verifies SHA-256, and
    /// atomically extracts the model synchronously on the calling thread.
    static func downloadAndExtract(
        progress: @escaping (Int) -> Void,
        onStage: @escaping (String) -> Void = { _ in }
    ) throws {
        let env = ProcessInfo.processInfo.environment
        let (urlString, expectedSHA) = try resolveSource(
            customURL: env["PARAKEET_MODEL_URL"],
            customSHA: env["PARAKEET_MODEL_SHA256"]
        )
        guard let url = URL(string: urlString) else {
            throw URLError(.badURL)
        }

        let fm = FileManager.default
        let dataDir = Paths.dataDir
        try fm.createDirectory(at: dataDir, withIntermediateDirectories: true)
        let part = dataDir.appendingPathComponent("model.tar.bz2.part")

        try downloadResumable(url: url, destination: part, progress: progress)

        DispatchQueue.main.async { onStage("Verifying speech model…") }
        let actual = try sha256File(at: part)
        guard actual == expectedSHA else {
            try? fm.removeItem(at: part)
            throw ModelError.checksum
        }

        DispatchQueue.main.async { onStage("Extracting speech model…") }
        let staging = dataDir.appendingPathComponent("model-extract-\(UUID().uuidString)", isDirectory: true)
        try? fm.removeItem(at: staging)
        try fm.createDirectory(at: staging, withIntermediateDirectories: true)
        defer {
            try? fm.removeItem(at: staging)
            try? fm.removeItem(at: part)
        }

        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/tar")
        p.arguments = ["-xjf", part.path, "-C", staging.path]
        try p.run()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else {
            throw ModelError.extraction
        }

        let extracted = staging.appendingPathComponent(Paths.modelDir.lastPathComponent, isDirectory: true)
        guard isReady(at: extracted) else {
            throw ModelError.missingFiles
        }

        let backup = dataDir.appendingPathComponent("model-old-\(UUID().uuidString)", isDirectory: true)
        try? fm.removeItem(at: backup)
        let hadExisting = fm.fileExists(atPath: Paths.modelDir.path)
        if hadExisting {
            try fm.moveItem(at: Paths.modelDir, to: backup)
        }
        do {
            try fm.moveItem(at: extracted, to: Paths.modelDir)
            if hadExisting {
                try? fm.removeItem(at: backup)
            }
        } catch {
            if hadExisting && fm.fileExists(atPath: backup.path) {
                try? fm.moveItem(at: backup, to: Paths.modelDir)
            }
            throw error
        }
    }

    private static func downloadResumable(
        url: URL,
        destination: URL,
        progress: @escaping (Int) -> Void
    ) throws {
        var lastError: Error?
        var lastPct = -1
        for attempt in 1...maxAttempts {
            do {
                let downloader = ResumableDownloader(destination: destination, lastPct: lastPct) { pct in
                    lastPct = pct
                    DispatchQueue.main.async { progress(pct) }
                }
                try downloader.download(url: url)
                return
            } catch {
                let ns = error as NSError
                if ns.domain == NSCocoaErrorDomain && ns.code == NSFileWriteOutOfSpaceError {
                    throw error
                }
                logStderr("model download attempt \(attempt)/\(maxAttempts) failed: \(error.localizedDescription)")
                lastError = error
                if attempt < maxAttempts {
                    Thread.sleep(forTimeInterval: TimeInterval(attempt * 2))
                }
            }
        }
        throw lastError ?? ModelError.incomplete
    }

    static func sha256File(at url: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            let chunk = try handle.read(upToCount: 64 * 1024) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    static func parseContentRangeTotal(_ header: String?) -> Int64? {
        guard let header, let slash = header.lastIndex(of: "/") else { return nil }
        let suffix = header[header.index(after: slash)...].trimmingCharacters(in: .whitespaces)
        return Int64(suffix)
    }

    private static func hasSize(_ dir: URL, _ name: String, _ minimum: UInt64) -> Bool {
        guard let m = try? FileManager.default.attributesOfItem(atPath: dir.appendingPathComponent(name).path) else {
            return false
        }
        return (m[.size] as? UInt64).map { $0 >= minimum } ?? false
    }
}

/// Streaming HTTP downloader supporting `Range` resume into a `.part` file.
private final class ResumableDownloader: NSObject, URLSessionDataDelegate {
    private let destination: URL
    private let onProgress: (Int) -> Void
    private var lastPct: Int
    private var existingOffset: Int64 = 0
    private var written: Int64 = 0
    private var expectedTotal: Int64 = 0
    private var fileHandle: FileHandle?
    private var outcome: Result<Void, Error>?
    private let sem = DispatchSemaphore(value: 0)

    init(destination: URL, lastPct: Int, onProgress: @escaping (Int) -> Void) {
        self.destination = destination
        self.lastPct = lastPct
        self.onProgress = onProgress
    }

    func download(url: URL) throws {
        let attrs = try? FileManager.default.attributesOfItem(atPath: destination.path)
        existingOffset = (attrs?[.size] as? NSNumber)?.int64Value ?? 0

        var request = URLRequest(url: url)
        request.timeoutInterval = 60
        if existingOffset > 0 {
            request.setValue("bytes=\(existingOffset)-", forHTTPHeaderField: "Range")
        }

        let session = URLSession(configuration: .default, delegate: self, delegateQueue: nil)
        let task = session.dataTask(with: request)
        task.resume()
        sem.wait()
        session.finishTasksAndInvalidate()
        try? fileHandle?.close()
        fileHandle = nil

        if let outcome {
            try outcome.get()
        } else {
            throw ModelError.incomplete
        }
    }

    func urlSession(
        _ session: URLSession,
        dataTask: URLSessionDataTask,
        didReceive response: URLResponse,
        completionHandler: @escaping (URLSession.ResponseDisposition) -> Void
    ) {
        guard let http = response as? HTTPURLResponse else {
            outcome = .failure(ModelError.incomplete)
            completionHandler(.cancel)
            return
        }
        if http.statusCode == 416 {
            try? FileManager.default.removeItem(at: destination)
            outcome = .failure(ModelError.incomplete)
            completionHandler(.cancel)
            return
        }
        guard (200..<300).contains(http.statusCode) else {
            outcome = .failure(NSError(
                domain: "talkist.model",
                code: http.statusCode,
                userInfo: [NSLocalizedDescriptionKey: "download failed (HTTP \(http.statusCode))"]
            ))
            completionHandler(.cancel)
            return
        }

        let resumed = (http.statusCode == 206 && existingOffset > 0)
        let contentLength = response.expectedContentLength > 0 ? response.expectedContentLength : 0
        if resumed {
            let rangeTotal = ModelStore.parseContentRangeTotal(http.value(forHTTPHeaderField: "Content-Range"))
            expectedTotal = rangeTotal ?? (existingOffset + contentLength)
            written = existingOffset
        } else {
            expectedTotal = contentLength
            written = 0
        }

        do {
            if !resumed || !FileManager.default.fileExists(atPath: destination.path) {
                FileManager.default.createFile(atPath: destination.path, contents: nil)
            }
            let fh = try FileHandle(forWritingTo: destination)
            if resumed {
                _ = try fh.seekToEnd()
            } else {
                try fh.truncate(atOffset: 0)
            }
            fileHandle = fh
            completionHandler(.allow)
        } catch {
            outcome = .failure(error)
            completionHandler(.cancel)
        }
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard let fileHandle else { return }
        do {
            try fileHandle.write(contentsOf: data)
            written += Int64(data.count)
            if expectedTotal > 0 {
                let pct = min(100, Int((written * 100) / expectedTotal))
                if pct != lastPct {
                    lastPct = pct
                    onProgress(pct)
                }
            }
        } catch {
            outcome = .failure(error)
            dataTask.cancel()
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        defer { sem.signal() }
        if outcome != nil { return }
        if let error {
            outcome = .failure(error)
            return
        }
        if expectedTotal > 0 && written != expectedTotal {
            outcome = .failure(ModelError.incomplete)
            return
        }
        outcome = .success(())
    }
}

final class DownloadDelegate: NSObject, URLSessionDownloadDelegate {
    let onProgress: (Int) -> Void
    var completion: (Result<URL, Error>) -> Void

    init(onProgress: @escaping (Int) -> Void, onComplete: @escaping (Result<URL, Error>) -> Void) {
        self.onProgress = onProgress
        self.completion = onComplete
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64, totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
        guard totalBytesExpectedToWrite > 0 else { return }
        onProgress(Int(totalBytesWritten * 100 / totalBytesExpectedToWrite))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error { completion(.failure(error)) }
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        if let http = downloadTask.response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            completion(.failure(NSError(
                domain: "talkist.model",
                code: 5,
                userInfo: [NSLocalizedDescriptionKey: "download failed (HTTP \(http.statusCode))"]
            )))
            return
        }
        completion(.success(location))
    }
}
