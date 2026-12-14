// SparkLine local dictation worker. JSON lines on stdout; stop/cancel on stdin.
import Foundation
import Speech
import AVFoundation

func emit(_ kind: String, _ text: String) {
    let data = try! JSONSerialization.data(withJSONObject: ["kind": kind, "text": text], options: [.sortedKeys])
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data([10]))
}
if CommandLine.arguments.contains("--version") {
    print("SparkLine speech worker protocol1 Apple on-device")
    exit(0)
}
if CommandLine.arguments.contains("--bundle-info") {
    let data = try! JSONSerialization.data(withJSONObject: ["bundle": Bundle.main.bundlePath,
        "microphone_description": Bundle.main.object(forInfoDictionaryKey: "NSMicrophoneUsageDescription") as? String ?? "",
        "speech_description": Bundle.main.object(forInfoDictionaryKey: "NSSpeechRecognitionUsageDescription") as? String ?? ""], options: [.sortedKeys])
    FileHandle.standardOutput.write(data); exit(0)
}
let language = CommandLine.arguments.dropFirst().first ?? "it-IT"
guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: language)) else {
    emit("error", "language"); exit(1)
}
if CommandLine.arguments.contains("--probe") {
    emit("availability", recognizer.supportsOnDeviceRecognition ? "local" : "unavailable")
    exit(0)
}
let engine = AVAudioEngine()
let request = SFSpeechAudioBufferRecognitionRequest()
request.requiresOnDeviceRecognition = true
request.shouldReportPartialResults = true
var task: SFSpeechRecognitionTask?
var tapped = false
var finished = false
var stopping = false
func releaseAudio() {
    engine.stop()
    if tapped { engine.inputNode.removeTap(onBus: 0); tapped = false }
    request.endAudio()
}
func finish(_ kind: String, _ text: String, _ status: Int32) {
    guard !finished else { return }
    finished = true
    releaseAudio()
    task?.cancel()
    emit(kind, text)
    exit(status)
}
func start() {
    guard recognizer.supportsOnDeviceRecognition, recognizer.isAvailable else {
        finish("error", "unavailable", 1); return
    }
    let input = engine.inputNode
    let format = input.outputFormat(forBus: 0)
    guard format.sampleRate > 0, format.channelCount > 0 else {
        finish("error", "device", 1); return
    }
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
        request.append(buffer)
    }
    tapped = true
    task = recognizer.recognitionTask(with: request) { result, error in
        DispatchQueue.main.async {
            guard !finished else { return }
            if let result = result {
                let text = result.bestTranscription.formattedString
                if result.isFinal { finish("final", text, 0) }
                else { emit("partial", text) }
            }
            if error != nil { finish("error", "recognition", 1) }
        }
    }
    do { engine.prepare(); try engine.start(); emit("state", "recording") }
    catch { finish("error", "device", 1) }
}
emit("state", "permission")
DispatchQueue.global().async {
    while let line = readLine() {
        DispatchQueue.main.async {
            if line == "cancel" { finish("cancelled", "", 0) }
            if line == "stop" && !stopping {
                stopping = true
                releaseAudio()
                emit("state", "transcribing")
            }
        }
    }
    DispatchQueue.main.async { finish("cancelled", "", 0) }
}
SFSpeechRecognizer.requestAuthorization { status in
    DispatchQueue.main.async {
        guard status == .authorized else { finish("error", "permission", 1); return }
        AVCaptureDevice.requestAccess(for: .audio) { allowed in
            DispatchQueue.main.async {
                guard allowed else { finish("error", "permission", 1); return }
                if !stopping { start() } else { finish("cancelled", "", 0) }
            }
        }
    }
}
RunLoop.main.run()
