import Foundation
import ImageIO
import Vision

// Decode the QR-sized crop of each captured desktop frame, at its original resolution.
// The encoded one-use credential is never printed or written to the evidence receipt.
guard CommandLine.arguments.count == 5 else { exit(1) }
var uri: String?
for index in [1, 3] {
    let filename = CommandLine.arguments[index]
    let bounds = CommandLine.arguments[index + 1].split(separator: ",").compactMap { Int($0) }
    guard bounds.count == 4,
          let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: filename) as CFURL, nil),
          let frame = CGImageSourceCreateImageAtIndex(source, 0, nil),
          let crop = frame.cropping(to: CGRect(x: bounds[0], y: bounds[1], width: bounds[2], height: bounds[3])) else { exit(1) }
    let request = VNDetectBarcodesRequest()
    request.symbologies = [.qr]
    try VNImageRequestHandler(cgImage: crop).perform([request])
    guard let candidates = request.results, candidates.count == 1,
          let decoded = candidates.first?.payloadStringValue, decoded.hasPrefix("peer://pair/"),
          uri == nil || decoded == uri else { exit(2) }
    uri = decoded
}
