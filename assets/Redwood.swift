// Draw in 1024-point, top-left coordinates. Run via scripts/bundle.sh.
import CoreGraphics
import Foundation
import ImageIO

let space = CGColorSpace(name: CGColorSpace.sRGB)!
func ink(_ hex: Int, _ alpha: CGFloat = 1) -> CGColor {
    let channels = [16, 8, 0].map { CGFloat((hex >> $0) & 255) / 255 }
    return CGColor(colorSpace: space, components: channels + [alpha])!
}

let canvas = CGContext(data: nil, width: 2048, height: 2048, bitsPerComponent: 8,
                       bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
canvas.translateBy(x: 0, y: 2048)
canvas.scaleBy(x: 2, y: -2)

func paint(_ path: CGPath, _ colors: [CGColor], from: CGPoint, to: CGPoint) {
    canvas.saveGState()
    canvas.addPath(path)
    canvas.clip()
    let ramp = CGGradient(colorsSpace: space, colors: colors as CFArray, locations: nil)!
    canvas.drawLinearGradient(ramp, start: from, end: to, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
    canvas.restoreGState()
}

func shade(_ path: CGPath, _ color: CGColor, drop: CGFloat, blur: CGFloat) {
    canvas.saveGState()
    canvas.setShadow(offset: CGSize(width: 0, height: -2 * drop), blur: 2 * blur, color: color)
    canvas.setFillColor(ink(0x17141c))
    canvas.addPath(path)
    canvas.fillPath()
    canvas.restoreGState()
}

// Continuous corners, with an inset rim following the same curve.
func plate(_ inset: CGFloat) -> CGPath {
    let path = CGMutablePath()
    for i in 0..<4 {
        var t = CGAffineTransform(translationX: 512, y: 512).rotated(by: .pi / 2 * CGFloat(i))
        t = t.scaledBy(x: (412 - inset) / 412, y: (412 - inset) / 412)
        let start = CGPoint(x: -148, y: -412).applying(t)
        if i == 0 { path.move(to: start) } else { path.addLine(to: start) }
        path.addLine(to: CGPoint(x: 148, y: -412).applying(t))
        path.addCurve(to: CGPoint(x: 412, y: -148).applying(t),
                      control1: CGPoint(x: 353, y: -412).applying(t),
                      control2: CGPoint(x: 412, y: -353).applying(t))
    }
    path.closeSubpath()
    return path
}

shade(plate(0), ink(0x01010b, 0.34), drop: 13, blur: 24)
paint(plate(0), [ink(0x74757f), ink(0x393941), ink(0x08090c)],
      from: CGPoint(x: 512, y: 100), to: CGPoint(x: 512, y: 924))
paint(plate(4), [ink(0x393a43), ink(0x212128), ink(0x101115)],
      from: CGPoint(x: 345, y: 104), to: CGPoint(x: 660, y: 920))

// The extruded edge and the cap share a rounded diamond footprint.
func slab(_ depth: CGFloat) -> CGPath {
    let p = CGMutablePath()
    p.move(to: CGPoint(x: -50, y: -136))
    p.addQuadCurve(to: CGPoint(x: 50, y: -136), control: CGPoint(x: 0, y: -158))
    p.addLine(to: CGPoint(x: 272, y: -36))
    p.addQuadCurve(to: CGPoint(x: 302, y: 0), control: CGPoint(x: 302, y: -22))
    p.addLine(to: CGPoint(x: 302, y: depth))
    p.addQuadCurve(to: CGPoint(x: 272, y: depth + 36), control: CGPoint(x: 302, y: depth + 22))
    p.addLine(to: CGPoint(x: 50, y: depth + 136))
    p.addQuadCurve(to: CGPoint(x: -50, y: depth + 136), control: CGPoint(x: 0, y: depth + 158))
    p.addLine(to: CGPoint(x: -272, y: depth + 36))
    p.addQuadCurve(to: CGPoint(x: -302, y: depth), control: CGPoint(x: -302, y: depth + 22))
    p.addLine(to: CGPoint(x: -302, y: 0))
    p.addQuadCurve(to: CGPoint(x: -272, y: -36), control: CGPoint(x: -302, y: -22))
    p.closeSubpath()
    return p
}

for layer in (0...2).reversed() {
    canvas.saveGState()
    canvas.translateBy(x: 512, y: CGFloat(362 + layer * 119))
    let body = slab(76)
    shade(body, ink(0x080311, 0.72), drop: 21, blur: 36)
    paint(body, [0xb62b32, 0xf3473e, 0xea3830, 0xf94a3f, 0xbe202d, 0xa9182a, 0xca2a31].map { ink($0) },
          from: CGPoint(x: -302, y: 0), to: CGPoint(x: 302, y: 0))
    paint(slab(5), [ink(0xffdbac), ink(0xff9670), ink(0xff674e)],
          from: CGPoint(x: -220, y: 40), to: CGPoint(x: 260, y: 90))
    paint(slab(0), [ink(0xffb693), ink(0xff7763), ink(0xff493d)],
          from: CGPoint(x: -100, y: -143), to: CGPoint(x: 78, y: 148))

    // One warm status light per shelf.
    let led = CGPath(ellipseIn: CGRect(x: -240, y: 84, width: 19, height: 22), transform: nil)
    shade(led, ink(0xffb17b, 0.9), drop: 0, blur: 13)
    paint(led, [ink(0xfffdef), ink(0xffcf9a)], from: CGPoint(x: 0, y: 84), to: CGPoint(x: 0, y: 106))
    canvas.restoreGState()
}

// A redwood stamped into the top face.
canvas.translateBy(x: 512, y: 353)
let tree = CGMutablePath()
let crown: [(CGFloat, CGFloat)] = [(0,-89), (91,-19), (52,-19), (121,29), (78,29),
                                   (147,76), (19,76), (19,103), (-19,103), (-19,76),
                                   (-147,76), (-78,29), (-121,29), (-52,-19), (-91,-19)]
tree.addLines(between: crown.map { CGPoint(x: $0.0, y: $0.1) })
tree.closeSubpath()
let mark = tree.copy(strokingWithWidth: 9, lineCap: .round, lineJoin: .round, miterLimit: 1)
canvas.setFillColor(ink(0xfff5e5))
canvas.addPath(mark)
canvas.fillPath()
canvas.addPath(tree)
canvas.fillPath()

let source = canvas.makeImage()!
let folder = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let n = size * scale
        let image = CGContext(data: nil, width: n, height: n, bitsPerComponent: 8,
                              bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        image.interpolationQuality = .high
        image.draw(source, in: CGRect(x: 0, y: 0, width: n, height: n))
        let file = folder.appendingPathComponent("icon_\(size)x\(size)\(scale == 2 ? "@2x" : "").png")
        let writer = CGImageDestinationCreateWithURL(file as CFURL, "public.png" as CFString, 1, nil)!
        CGImageDestinationAddImage(writer, image.makeImage()!, nil)
        precondition(CGImageDestinationFinalize(writer))
    }
}
