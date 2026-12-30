// graphene text recognition: prints every text line Vision finds in the PNG on standard input as
// "text<TAB>x1<TAB>y1<TAB>x2<TAB>y2" in pixels (origin top-left).
// Used for UI the accessibility tree does not expose (secure PIN pads, games, canvases).
// `--fast` uses the recogniser that needs no model loaded first: good at words, blind to digits on their own.
// `--warm` only has the exact recogniser load its model, unless another process is at it already.
// `--cpu` keeps Vision off the Neural Engine, which fails when several processes use it at once.
import AppKit
import Foundation
import Vision

let options = CommandLine.arguments.dropFirst()

// Ends with the graphene that started it, and in any case after a while: Vision can hang for hours when the Neural Engine's
// compiler is stuck, and helpers left behind keep it stuck for every later one.
let parent = getppid()
let limit = Date().addingTimeInterval(100)
Thread.detachNewThread {
  while true {
    if parent == 1 || getppid() != parent || Date() > limit { _exit(3) }
    Thread.sleep(forTimeInterval: 0.5)
  }
}

// One exact read at a time on this computer: several at once are what gets it stuck.
if !options.contains("--fast") {
  let lock = open(URL(fileURLWithPath: CommandLine.arguments[0]).deletingLastPathComponent().path + "/ocr.lock", O_CREAT | O_RDWR, 0o600)
  if lock >= 0 && flock(lock, LOCK_EX | (options.contains("--warm") ? LOCK_NB : 0)) != 0 && options.contains("--warm") { exit(0) }
}

guard let img = NSImage(data: FileHandle.standardInput.readDataToEndOfFile()),
  let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil)
else {
  FileHandle.standardError.write("usage: graphene-ocr [--fast] [--warm] [--cpu] < image.png\n".data(using: .utf8)!)
  exit(2)
}
let (w, h) = (Double(cg.width), Double(cg.height))
let request = VNRecognizeTextRequest()
request.recognitionLevel = options.contains("--fast") ? .fast : .accurate
request.usesLanguageCorrection = false
if options.contains("--cpu") { request.usesCPUOnly = true }
do {
  try VNImageRequestHandler(cgImage: cg).perform([request])
} catch {
  // (An error that leaves main crashes the process, and macOS then spends seconds on a crash report.)
  FileHandle.standardError.write("\(error)\n".data(using: .utf8)!)
  exit(1)
}
for o in request.results ?? [] {
  guard let c = o.topCandidates(1).first else { continue }
  let b = o.boundingBox
  print(
    String(
      format: "%@\t%.0f\t%.0f\t%.0f\t%.0f", c.string.replacingOccurrences(of: "\t", with: " "),
      b.minX * w, (1 - b.maxY) * h, b.maxX * w, (1 - b.minY) * h))
}
