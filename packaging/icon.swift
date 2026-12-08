// Draws Ina's icon: swift icon.swift <logo.svg> <out.png> <size> <plate #rrggbb> <ink #rrggbb> [full]
// With `full`, the plate fills the image, as a favicon does, rather than sitting on Apple's grid.
// The jellyfish is assets/logo.svg; only its colours are chosen here, so another colourway is two arguments.
import AppKit

let args = CommandLine.arguments
let (logo, out, size) = (args[1], args[2], Int(args[3])!)

func color(_ hex: String) -> CGColor {
    let v = Int(hex.trimmingCharacters(in: CharacterSet(charactersIn: "#")), radix: 16)!
    return CGColor(srgbRed: CGFloat(v >> 16 & 255) / 255, green: CGFloat(v >> 8 & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
}
let (plate, ink) = (color(args[4]), color(args[5]))
let full = args.count > 6 && args[6] == "full"

/// The `d` of the path with this id, made a CGPath. The logo uses only M, C, V and Z, all absolute.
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

let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
// Drawn on a 1024 grid, y down as in the SVG.
ctx.scaleBy(x: CGFloat(size) / 1024, y: CGFloat(size) / 1024)
ctx.translateBy(x: 0, y: 1024); ctx.scaleBy(x: 1, y: -1)

// The plate, on Apple's grid: 824 points with a 100 point margin. Or the whole image, for a favicon.
let (edge, round): (CGFloat, CGFloat) = full ? (0, 200) : (100, 186)
ctx.addPath(CGPath(roundedRect: CGRect(x: edge, y: edge, width: 1024 - 2 * edge, height: 1024 - 2 * edge), cornerWidth: round, cornerHeight: round, transform: nil))
ctx.setFillColor(plate); ctx.fillPath()

// Its extent, line included: x 14 to 286 and y 32 to 258. Up to 32 pixels it is a little bigger and bolder.
let small = size <= 32
let s = (full ? 0.78 * 1024 : (small ? 0.76 : 0.70) * 824) / 272
ctx.translateBy(x: 512, y: 512); ctx.scaleBy(x: s, y: s); ctx.translateBy(x: -150, y: -(32 + 258) / 2)
ctx.setStrokeColor(ink); ctx.setLineCap(.round); ctx.setLineJoin(.round)
ctx.setLineWidth(small ? 20 : 16)
for id in ["bell", "eyes"] { ctx.addPath(path(id)); ctx.strokePath() }

try! NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
