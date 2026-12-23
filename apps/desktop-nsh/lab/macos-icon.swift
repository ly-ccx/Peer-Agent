// From apps/desktop-nsh, run:
// swift lab/macos-icon.swift build/icon.png /tmp/Peer.iconset
// iconutil -c icns /tmp/Peer.iconset -o build/icon.icns
// Pass an extracted PNG as the second argument to verify the decoded pixels.
import Foundation
import ImageIO
import CoreGraphics

let input = URL(fileURLWithPath: CommandLine.arguments[1])
let output = URL(fileURLWithPath: CommandLine.arguments[2])
let source = CGImageSourceCreateWithURL(input as CFURL, nil)!
let original = CGImageSourceCreateImageAtIndex(source, 0, nil)!
precondition(original.width == 1024 && original.height == 1024)

func resized(_ n: Int) -> CGImage {
    if n == original.width { return original }
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceThumbnailMaxPixelSize: n
    ]
    return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)!
}

func pixels(_ image: CGImage) -> [UInt8] {
    let n = image.width
    precondition(image.height == n)
    let info = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
    let context = CGContext(data: nil, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n * 4,
                            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: info)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: n, height: n))
    return Array(Data(bytes: context.data!, count: n * n * 4))
}

// The runtime Dock variants carry their own transparent margin. The bundle
// must supply full bleed artwork, as the public system icon pipeline masks it.
precondition(pixels(original)[3] == 255)
if output.pathExtension == "iconset" {
    try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    for size in [16, 32, 128, 256, 512] {
        for factor in 1...2 {
            let suffix = factor == 2 ? "@2x" : ""
            let url = output.appendingPathComponent("icon_\(size)x\(size)\(suffix).png")
            let n = size * factor
            if n == original.width {
                try Data(contentsOf: input).write(to: url)
            } else {
                let dest = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
                CGImageDestinationAddImage(dest, resized(n), nil)
                precondition(CGImageDestinationFinalize(dest))
            }
        }
    }
} else {
    let raster = CGImageSourceCreateWithURL(output as CFURL, nil)!
    let image = CGImageSourceCreateImageAtIndex(raster, 0, nil)!
    let n = image.width
    let data = pixels(image)
    let reference = pixels(resized(n))
    let middle = (n / 2 * n + n / 2) * 4 + 3
    let corners = [0, n - 1, n * (n - 1), n * n - 1].map { data[$0 * 4 + 3] }
    // iconutil encodes small rasters as legacy ARGB. Verify the complete
    // alpha plane at every size and all channels at the source resolution.
    let maxError = stride(from: 3, to: data.count, by: 4).map {
        abs(Int(data[$0]) - Int(reference[$0]))
    }.max()!
    print(output.lastPathComponent, n, "corners", corners, "center", data[middle], "maxAlphaError", maxError)
    precondition(corners.allSatisfy { $0 == 255 })
    precondition(data[middle] == reference[middle])
    precondition(maxError == 0)
    if n == original.width { precondition(data == reference) }
}
