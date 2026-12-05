// Draws the app icon: "Human Text Editor" on a paper tile, with a caret.
//
//   swift scripts/make-icon.swift out.png [--ios]
//
// Writes a 1024×1024 PNG laid out on the macOS icon grid (an 824 pt tile
// centred on the canvas, with room for its shadow). scripts/make-icon.sh
// turns it into the .icns and PNGs the app ships with.
//
// With --ios the paper fills the whole canvas, square and opaque: iOS cuts
// the corners and draws the shadow itself, and refuses an icon with an
// alpha channel.

import AppKit

let canvas = 1024
let ios = CommandLine.arguments.dropFirst(2) == ["--ios"]
guard CommandLine.arguments.count == 2 || ios else {
    FileHandle.standardError.write("usage: make-icon.swift out.png [--ios]\n".data(using: .utf8)!)
    exit(2)
}
let output = URL(fileURLWithPath: CommandLine.arguments[1])

let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: canvas, pixelsHigh: canvas,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
rep.size = NSSize(width: canvas, height: canvas)  // 1 point = 1 pixel
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

func srgb(_ hex: UInt32, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(
        srgbRed: CGFloat((hex >> 16) & 0xff) / 255,
        green: CGFloat((hex >> 8) & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255,
        alpha: alpha)
}

// ---- tile -------------------------------------------------------------------

let tile =
    ios
    ? NSRect(x: 0, y: 0, width: canvas, height: canvas)
    : NSRect(x: 100, y: 100, width: 824, height: 824)
let shape =
    ios ? NSBezierPath(rect: tile) : NSBezierPath(roundedRect: tile, xRadius: 185, yRadius: 185)

if !ios {
    NSGraphicsContext.saveGraphicsState()
    let shadow = NSShadow()
    shadow.shadowColor = NSColor(white: 0, alpha: 0.30)
    shadow.shadowOffset = NSSize(width: 0, height: -10)
    shadow.shadowBlurRadius = 24
    shadow.set()
    srgb(0xF6F1E7).setFill()
    shape.fill()
    NSGraphicsContext.restoreGraphicsState()
}

// Paper: lighter at the top.
NSGradient(starting: srgb(0xFFFDF8), ending: srgb(0xEFE8DA))!.draw(in: shape, angle: -90)
if !ios {
    NSGraphicsContext.saveGraphicsState()
    shape.addClip()
    srgb(0x000000, 0.07).setStroke()
    shape.lineWidth = 4
    shape.stroke()
    NSGraphicsContext.restoreGraphicsState()
}

// ---- words ------------------------------------------------------------------

let words = ["Human", "Text", "Editor"]
let ink = srgb(0x1F1D1A)
let accent = srgb(0x2383E2)  // the editor's accent colour (light theme)

func serif(_ size: CGFloat) -> NSFont {
    let bold = NSFont.systemFont(ofSize: size, weight: .bold)
    guard let descriptor = bold.fontDescriptor.withDesign(.serif),
        let font = NSFont(descriptor: descriptor, size: size)
    else { return bold }
    return font
}

// The iOS mask cuts further into the corners than the macOS tile's own.
let margin: CGFloat = ios ? 170 : 118
let caretRoom: CGFloat = 40
let maxWidth = tile.width - 2 * margin - caretRoom
let maxHeight = tile.height - 2 * margin

// The largest size at which the three lines fit the tile.
var size: CGFloat = 260
var font = serif(size)
var lineHeight: CGFloat = 0
while size > 40 {
    font = serif(size)
    lineHeight = (font.ascender - font.descender) * 0.93
    let widest = words.map {
        NSAttributedString(string: $0, attributes: [.font: font]).size().width
    }.max()!
    if widest <= maxWidth && lineHeight * CGFloat(words.count) <= maxHeight { break }
    size -= 2
}

let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: ink]
let blockHeight = lineHeight * CGFloat(words.count)
// Optically centred: cap height above, a little descender below.
let top = tile.midY + blockHeight / 2 - font.descender * 0.35
// Centred as a block: the widest line, or the last one with its caret.
let widths = words.map { NSAttributedString(string: $0, attributes: attributes).size().width }
let caretGap = size * 0.07
let caretWidth = max(10, size * 0.09)
let blockWidth = max(widths.max()!, widths.last! + caretGap + caretWidth)
let left = tile.midX - blockWidth / 2
var lastBaseline: CGFloat = 0
var lastWidth: CGFloat = 0
for (i, word) in words.enumerated() {
    let baseline = top - lineHeight * CGFloat(i) - font.ascender
    let text = NSAttributedString(string: word, attributes: attributes)
    // draw(at:) places the line's origin, which sits on the descender.
    text.draw(at: NSPoint(x: left, y: baseline + font.descender))
    lastBaseline = baseline
    lastWidth = text.size().width
}

// ---- caret ------------------------------------------------------------------

let caret = NSRect(
    x: left + lastWidth + caretGap,
    y: lastBaseline - size * 0.10,
    width: caretWidth,
    height: font.capHeight + size * 0.24)
accent.setFill()
NSBezierPath(roundedRect: caret, xRadius: caret.width / 2, yRadius: caret.width / 2).fill()

NSGraphicsContext.restoreGraphicsState()
if ios {
    // Redraw into a bitmap that has no alpha channel at all.
    let opaque = CGContext(
        data: nil, width: canvas, height: canvas, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    opaque.draw(rep.cgImage!, in: CGRect(x: 0, y: 0, width: canvas, height: canvas))
    let destination = CGImageDestinationCreateWithURL(
        output as CFURL, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(destination, opaque.makeImage()!, nil)
    guard CGImageDestinationFinalize(destination) else { fatalError("could not write \(output.path)") }
} else {
    try! rep.representation(using: .png, properties: [:])!.write(to: output)
}
print("wrote \(output.path) (\(Int(size)) pt type)")
