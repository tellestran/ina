// Gives a file the disk image's Applications folder icon: swift folder.swift <file> [preview.png]
// The system's own folder icon is drawn dark on some Macs and vanishes on the image's dark background,
// so the alias to /Applications in the image wears this one: blue, lit from above, with Ina's lavender in it.
import AppKit

let args = CommandLine.arguments
let size = 1024

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: alpha)
}
let space = CGColorSpace(name: CGColorSpace.sRGB)!
func gradient(_ stops: [(CGFloat, CGColor)]) -> CGGradient {
    CGGradient(colorsSpace: space, colors: stops.map(\.1) as CFArray, locations: stops.map(\.0))!
}

let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
// Drawn on a 128 point grid, y down.
ctx.translateBy(x: 0, y: CGFloat(size)); ctx.scaleBy(x: CGFloat(size) / 128, y: -CGFloat(size) / 128)

func rounded(_ r: CGRect, _ radius: CGFloat) -> CGPath {
    CGPath(roundedRect: r, cornerWidth: radius, cornerHeight: radius, transform: nil)
}
/// Fills `path` with a gradient running from its top to its bottom (or corner to corner).
func fill(_ path: CGPath, _ g: CGGradient, diagonal: Bool = false) {
    ctx.saveGState(); ctx.addPath(path); ctx.clip()
    let b = path.boundingBox
    ctx.drawLinearGradient(g, start: CGPoint(x: b.minX, y: b.minY), end: CGPoint(x: diagonal ? b.maxX : b.minX, y: b.maxY), options: [])
    ctx.restoreGState()
}

// The back, with its tab.
let back = CGMutablePath()
back.move(to: CGPoint(x: 8, y: 40))
back.addArc(tangent1End: CGPoint(x: 8, y: 21), tangent2End: CGPoint(x: 30, y: 21), radius: 9)
back.addLine(to: CGPoint(x: 45, y: 21))
back.addQuadCurve(to: CGPoint(x: 49.4, y: 22.9), control: CGPoint(x: 47.6, y: 21))
back.addLine(to: CGPoint(x: 57.4, y: 31.5))
back.addArc(tangent1End: CGPoint(x: 120, y: 31.5), tangent2End: CGPoint(x: 120, y: 60), radius: 9)
back.addArc(tangent1End: CGPoint(x: 120, y: 109.5), tangent2End: CGPoint(x: 60, y: 109.5), radius: 9)
back.addArc(tangent1End: CGPoint(x: 8, y: 109.5), tangent2End: CGPoint(x: 8, y: 60), radius: 9)
back.closeSubpath()
let front = rounded(CGRect(x: 8, y: 41, width: 112, height: 75), 9)

ctx.beginTransparencyLayer(auxiliaryInfo: nil)
// The whole folder casts one shadow below it. Shadows are in pixels with y up, whatever the grid.
ctx.setShadow(offset: CGSize(width: 0, height: -20), blur: 32, color: color(0, 0.45))
ctx.beginTransparencyLayer(auxiliaryInfo: nil)

fill(back, gradient([(0, color(0x4a7fc9)), (1, color(0x2c5596))]))

// Two sheets of paper inside, a little askew.
for (rect, angle, centre, top, bottom) in [
    (CGRect(x: 20, y: 30, width: 86, height: 52), -4.0, CGPoint(x: 63, y: 56), 0xffffff as UInt32, 0xdfe7f3 as UInt32),
    (CGRect(x: 26, y: 34, width: 80, height: 50), 3.0, CGPoint(x: 66, y: 59), 0xf4f7fc, 0xe6ecf5),
] {
    ctx.saveGState()
    ctx.translateBy(x: centre.x, y: centre.y); ctx.rotate(by: angle * .pi / 180); ctx.translateBy(x: -centre.x, y: -centre.y)
    fill(rounded(rect, 4), gradient([(0, color(top)), (1, color(bottom))]))
    ctx.restoreGState()
}

// The front, lit from above, with a sheen across it and a bright top edge.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: 10), blur: 24, color: color(0x1b3a6b, 0.5))
ctx.addPath(front); ctx.setFillColor(color(0x5f97e0)); ctx.fillPath()
ctx.restoreGState()
fill(front, gradient([(0, color(0x8dbdf6)), (0.55, color(0x5f97e0)), (1, color(0x3f74c4))]))
fill(front, gradient([(0, color(0xffffff, 0.28)), (0.45, color(0xffffff, 0))]), diagonal: true)
let lip = CGMutablePath()
lip.move(to: CGPoint(x: 17, y: 41.75)); lip.addLine(to: CGPoint(x: 111, y: 41.75))
lip.addArc(tangent1End: CGPoint(x: 119.25, y: 41.75), tangent2End: CGPoint(x: 119.25, y: 50), radius: 8.25)
ctx.addPath(lip); ctx.setStrokeColor(color(0xffffff, 0.55)); ctx.setLineWidth(1.5); ctx.setLineCap(.round); ctx.strokePath()

// Apps, pressed into the front: four tiles, one of them Ina's lavender.
let tiles = [CGPoint(x: 46, y: 62), CGPoint(x: 67, y: 62), CGPoint(x: 46, y: 83), CGPoint(x: 67, y: 83)]
for t in tiles {
    ctx.addPath(rounded(CGRect(x: t.x, y: t.y + 1.4, width: 15, height: 15), 4)); ctx.setFillColor(color(0x2c5596, 0.55)); ctx.fillPath()
}
for (i, t) in tiles.enumerated() {
    ctx.addPath(rounded(CGRect(x: t.x, y: t.y, width: 15, height: 15), 4)); ctx.setFillColor(color(i == 3 ? 0xbdb4e6 : 0xcfe2fb)); ctx.fillPath()
}

ctx.endTransparencyLayer()
ctx.endTransparencyLayer()

let image = ctx.makeImage()!
if args.count > 2 {
    try! NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
}
guard NSWorkspace.shared.setIcon(NSImage(cgImage: image, size: NSSize(width: 512, height: 512)), forFile: args[1]) else {
    FileHandle.standardError.write("Couldn't give \(args[1]) its icon\n".data(using: .utf8)!)
    exit(1)
}
