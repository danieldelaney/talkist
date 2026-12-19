import Foundation
import SherpaOnnx

// Offline Parakeet decode worker. One thread owns the recognizer; utterances
// arrive as 16 kHz mono f32 buffers and get pasted at the cursor.
enum Recognizer {
    /// Validates model files, loads the recognizer, and spawns the worker
    /// thread. Returns false if model files are missing or unreadable.
    static func spawn(
        modelDir: URL,
        numThreads: Int,
        queue: UtteranceQueue<[Float]>,
        statusChannel: StatusChannel
    ) -> Bool {
        guard ModelStore.isReady(at: modelDir) else {
            logStderr("asr load skipped: model files incomplete")
            return false
        }
        let requiredFiles = ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"]
        for name in requiredFiles {
            let path = modelDir.appendingPathComponent(name).path
            guard FileManager.default.isReadableFile(atPath: path) else {
                logStderr("asr load skipped: unreadable \(name)")
                return false
            }
        }

        let feat = sherpaOnnxFeatureConfig()
        let transducer = sherpaOnnxOfflineTransducerModelConfig(
            encoder: modelDir.appendingPathComponent("encoder.int8.onnx").path,
            decoder: modelDir.appendingPathComponent("decoder.int8.onnx").path,
            joiner: modelDir.appendingPathComponent("joiner.int8.onnx").path
        )
        let modelConfig = sherpaOnnxOfflineModelConfig(
            tokens: modelDir.appendingPathComponent("tokens.txt").path,
            transducer: transducer,
            numThreads: numThreads,
            modelType: "nemo_transducer"
        )
        var recognizerConfig = sherpaOnnxOfflineRecognizerConfig(featConfig: feat, modelConfig: modelConfig)
        let recognizer = SherpaOnnxOfflineRecognizer(config: &recognizerConfig)
        logStderr("asr ready")

        let debugEnv = ProcessInfo.processInfo.environment["TALKIST_DEBUG_TRANSCRIPTS"]
        let debugTranscripts = (debugEnv == "1" || debugEnv?.lowercased() == "true")

        Thread.detachNewThread {
            while true {
                let samples = queue.dequeue()
                let started = Date()
                let result = recognizer.decode(samples: samples, sampleRate: 16000)
                let text = result.text.trimmingCharacters(in: .whitespacesAndNewlines)
                let elapsed = String(format: "%.2f", Date().timeIntervalSince(started))
                if debugTranscripts {
                    logStderr("decode: \(elapsed)s, text=\(String(reflecting: text))")
                } else {
                    logStderr("decode: \(elapsed)s (\(text.count) chars)")
                }
                if !text.isEmpty {
                    Paster.paste(text)
                }
                statusChannel.send(.idle)
            }
        }
        return true
    }
}
