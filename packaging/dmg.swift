// Draws the disk image window's background: swift dmg.swift <logo.svg> <out.png> <scale> <app x> <folder x> <icon y> <label y>
// In points the window is 660 by 420, y down; `scale` 2 draws it for Retina. The positions are where
// bundle.sh tells Finder to put the icons (their centres) and where Finder then puts their labels,
// so what is drawn under them lines up.
import AppKit

let args = CommandLine.arguments
let (logo, out, scale) = (args[1], args[2], CGFloat(Double(args[3])!))
let (appX, folderX, iconY, labelY) = (CGFloat(Double(args[4])!), CGFloat(Double(args[5])!), CGFloat(Double(args[6])!), CGFloat(Double(args[7])!))
let (width, height): (CGFloat, CGFloat) = (660, 420)

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: alpha)
}
let ink = 0x0c0b10 as UInt32, lavender = 0xbdb4e6 as UInt32

/// The `d` of the path with this id in logo.svg, made a CGPath. As in icon.swift: M, C, V and Z, all absolute.
func path(_ id: String) -> CGPath {
    let svg = try! String(contentsOfFile: logo, encoding: .utf8)
    let start = svg.range(of: "id=\"\(id)\"")!.upperBound
    let d = svg[svg.range(of: "d=\"", range: start..<svg.endIndex)!.upperBound...].prefix { $0 != "\"" }
    var tokens = d.replacingOccurrences(of: ",", with: " ").split(separator: " ").map(String.init)[...]
    let p = CGMutablePath()
    var op = "", at = CGPoint.zero
    func num() -> CGFloat { CGFloat(Double(tokens.popFirst()!)!) }
    while let t = tokens.first {
        if let c = t.first, c.isLetter { op = String(c); tokens.removeFirst(); if t.count > 1 { tokens.insert(String(t.dropFirst()), at: tokens.startIndex) } }
        switch op {
        case "M": at = CGPoint(x: num(), y: num()); p.move(to: at)
        case "C": let a = CGPoint(x: num(), y: num()), b = CGPoint(x: num(), y: num()); at = CGPoint(x: num(), y: num()); p.addCurve(to: at, control1: a, control2: b)
        case "V": at = CGPoint(x: at.x, y: num()); p.addLine(to: at)
        case "Z": p.closeSubpath(); op = ""
        default: fatalError("logo.svg: \(op) isn't drawn")
        }
    }
    return p
}

let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: Int(width * scale), height: Int(height * scale), bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
ctx.scaleBy(x: scale, y: scale)
ctx.translateBy(x: 0, y: height); ctx.scaleBy(x: 1, y: -1)
// AppKit's text draws through the current graphics context, flipped as this one is.
NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)

func gradient(_ stops: [(CGFloat, CGColor)]) -> CGGradient {
    CGGradient(colorsSpace: space, colors: stops.map(\.1) as CFArray, locations: stops.map(\.0))!
}

/// A radial gradient stretched to an ellipse of radii `rx` and `ry` about `c`.
func ellipse(_ c: CGPoint, _ rx: CGFloat, _ ry: CGFloat, _ g: CGGradient, fillPast: Bool = false) {
    ctx.saveGState()
    ctx.translateBy(x: c.x, y: c.y); ctx.scaleBy(x: 1, y: ry / rx)
    ctx.drawRadialGradient(g, startCenter: .zero, startRadius: 0, endCenter: .zero, endRadius: rx, options: fillPast ? [.drawsAfterEndLocation] : [])
    ctx.restoreGState()
}

// A light from above, falling off into a vignette.
ctx.setFillColor(color(ink)); ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
ellipse(CGPoint(x: width / 2, y: -0.1 * height), 0.7 * width, 0.85 * height, gradient([(0, color(0x1d1a29)), (0.45, color(0x12101a)), (0.75, color(ink)), (1, color(ink))]))
ellipse(CGPoint(x: width / 2, y: 0.4 * height), 1.2 * width, 0.9 * height, gradient([(0, color(0, 0)), (0.55, color(0, 0)), (1, color(0, 0.55))]), fillPast: true)

// The jellyfish, faint, half out of the top right corner.
ctx.saveGState()
ctx.translateBy(x: width - 260, y: -30)
ctx.setStrokeColor(color(lavender, 0.045)); ctx.setLineWidth(5); ctx.setLineCap(.round); ctx.setLineJoin(.round)
for id in ["bell", "eyes"] { ctx.addPath(path(id)); ctx.strokePath() }
ctx.restoreGState()

func text(_ s: String, size: CGFloat, color c: CGColor, centre: CGPoint, weight: NSFont.Weight = .regular) {
    let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: NSColor(cgColor: c)!]
    let a = NSAttributedString(string: s, attributes: attrs)
    let sz = a.size()
    a.draw(at: CGPoint(x: centre.x - sz.width / 2, y: centre.y - sz.height / 2))
}

ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -1), blur: 0, color: color(0, 0.6))
text("Drag Ina into Applications", size: 15, color: color(0xc9c5d6), centre: CGPoint(x: width / 2, y: 50))
ctx.restoreGState()

// What each icon stands on: a pedestal and its shadow on the floor.
for x in [appX, folderX] {
    let floor = iconY + 64
    ellipse(CGPoint(x: x, y: floor), 80, 22, gradient([(0, color(0x221f2e)), (0.7, color(0x17151f)), (1, color(0x17151f, 0))]))
    ctx.saveGState()
    ctx.addEllipse(in: CGRect(x: x - 80, y: floor - 22, width: 160, height: 44)); ctx.clip()
    ctx.setStrokeColor(color(lavender, 0.10)); ctx.setLineWidth(1)
    ctx.addArc(center: CGPoint(x: x, y: floor + 260), radius: 281, startAngle: -.pi * 0.63, endAngle: -.pi * 0.37, clockwise: false); ctx.strokePath()
    ctx.restoreGState()
    ellipse(CGPoint(x: x, y: iconY + 61), 48, 9, gradient([(0, color(0, 0.75)), (1, color(0, 0))]))
}

// The arrow, a tentacle reaching across, glowing a little.
ctx.saveGState()
let from = appX + 70, to = folderX - 70
ctx.translateBy(x: from, y: iconY - 22); ctx.scaleBy(x: (to - from) / 180, y: 1)
let arrow = CGMutablePath()
arrow.move(to: CGPoint(x: 6, y: 46))
arrow.addCurve(to: CGPoint(x: 70, y: 34), control1: CGPoint(x: 26, y: 20), control2: CGPoint(x: 46, y: 56))
arrow.addCurve(to: CGPoint(x: 138, y: 30), control1: CGPoint(x: 94, y: 12), control2: CGPoint(x: 112, y: 50))
arrow.addCurve(to: CGPoint(x: 164, y: 28), control1: CGPoint(x: 148, y: 22), control2: CGPoint(x: 156, y: 22))
ctx.setShadow(offset: .zero, blur: 6, color: color(lavender, 0.45))
ctx.setStrokeColor(color(lavender)); ctx.setLineWidth(2.5); ctx.setLineCap(.round); ctx.setLineJoin(.round)
ctx.setLineDash(phase: 0, lengths: [0.01, 7])
ctx.addPath(arrow); ctx.strokePath()
ctx.setLineDash(phase: 0, lengths: [])
ctx.move(to: CGPoint(x: 154, y: 18)); ctx.addLine(to: CGPoint(x: 166, y: 29)); ctx.addLine(to: CGPoint(x: 152, y: 38)); ctx.strokePath()
ctx.restoreGState()

// Finder draws the labels white in Dark mode and black in Light mode, and a file's name can't be changed
// to hide them. A pill in a lavender grey that passes about 4.5:1 with both keeps them readable either way.
for (x, label) in [(appX, "Ina"), (folderX, "Applications")] {
    let w = NSAttributedString(string: label, attributes: [.font: NSFont.systemFont(ofSize: 13)]).size().width + 16
    let pill = CGPath(roundedRect: CGRect(x: x - w / 2, y: labelY - 10, width: w, height: 20), cornerWidth: 10, cornerHeight: 10, transform: nil)
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -1), blur: 3, color: color(0, 0.4))
    ctx.addPath(pill); ctx.setFillColor(color(0x77738a)); ctx.fillPath()
    ctx.restoreGState()
}

// Said before anyone meets it: an app that isn't notarized is stopped the first time.
// Kept above the bottom 40 points, which a Finder showing its tab bar pushes out of the window.
let band = height - 104
ctx.setFillColor(color(0x1d1a24)); ctx.fill(CGRect(x: 120, y: band, width: width - 240, height: 1))
let note = "macOS asks once on first open: System Settings › Privacy & Security › Open Anyway"
let noteWidth = NSAttributedString(string: note, attributes: [.font: NSFont.systemFont(ofSize: 12)]).size().width
let grey = color(0x8f8b9c)
let start = width / 2 - (noteWidth + 22) / 2
ctx.setStrokeColor(grey); ctx.setLineWidth(1.4); ctx.setLineCap(.round)
ctx.addEllipse(in: CGRect(x: start + 0.5, y: band + 21 - 6.5, width: 13, height: 13)); ctx.strokePath()
ctx.move(to: CGPoint(x: start + 7, y: band + 20.2)); ctx.addLine(to: CGPoint(x: start + 7, y: band + 24.2)); ctx.strokePath()
ctx.move(to: CGPoint(x: start + 7, y: band + 17.8)); ctx.addLine(to: CGPoint(x: start + 7, y: band + 17.9)); ctx.strokePath()
text(note, size: 12, color: grey, centre: CGPoint(x: start + 22 + noteWidth / 2, y: band + 21))

let rep = NSBitmapImageRep(cgImage: ctx.makeImage()!)
// Points, not pixels: so the Retina image is taken as twice as sharp rather than twice as big.
rep.size = NSSize(width: width, height: height)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
