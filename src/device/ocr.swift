// graphene text recognition: prints every text line Vision finds in a PNG as
// "text<TAB>x1<TAB>y1<TAB>x2<TAB>y2" in pixels (origin top-left).
// Used for UI the accessibility tree does not expose (secure PIN pads, games, canvases).
// `--cpu` after the path keeps Vision off the Neural Engine, which fails when several processes use it at once.
import AppKit
import Foundation
import Vision

guard CommandLine.arguments.count > 1,
  let img = NSImage(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])),
  let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil)
else {
  FileHandle.standardError.write("usage: graphene-ocr <image.png>\n".data(using: .utf8)!)
  exit(2)
}
let (w, h) = (Double(cg.width), Double(cg.height))
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
if CommandLine.arguments.dropFirst(2).contains("--cpu") { request.usesCPUOnly = true }
try VNImageRequestHandler(cgImage: cg).perform([request])
for o in request.results ?? [] {
  guard let c = o.topCandidates(1).first else { continue }
  let b = o.boundingBox
  print(
    String(
      format: "%@\t%.0f\t%.0f\t%.0f\t%.0f", c.string.replacingOccurrences(of: "\t", with: " "),
      b.minX * w, (1 - b.maxY) * h, b.maxX * w, (1 - b.minY) * h))
}
