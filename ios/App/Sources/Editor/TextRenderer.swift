import HTECore
import UIKit

/// How the document looks in the text view: fonts for the inline styles,
/// and, when asked, a tint behind each character for where it came from.
struct TextRenderer {
    var showTrust = false

    private static let paragraph: NSParagraphStyle = {
        let style = NSMutableParagraphStyle()
        style.lineSpacing = 3
        style.paragraphSpacing = 10
        return style
    }()

    private static func font(_ style: Style) -> UIFont {
        let base = UIFont.preferredFont(forTextStyle: .body)
        var traits: UIFontDescriptor.SymbolicTraits = []
        if style.contains(.bold) { traits.insert(.traitBold) }
        if style.contains(.italic) { traits.insert(.traitItalic) }
        guard !traits.isEmpty, let descriptor = base.fontDescriptor.withSymbolicTraits(traits) else { return base }
        return UIFont(descriptor: descriptor, size: base.pointSize)
    }

    /// `trust` nil is text with nothing to say about itself: the line break
    /// between two blocks.
    func attributes(style: Style, trust: Trust?) -> [NSAttributedString.Key: Any] {
        var attributes: [NSAttributedString.Key: Any] = [
            .font: TextRenderer.font(style),
            .foregroundColor: UIColor.label,
            .paragraphStyle: TextRenderer.paragraph,
        ]
        if style.contains(.underline) { attributes[.underlineStyle] = NSUnderlineStyle.single.rawValue }
        if style.contains(.strike) { attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
        if showTrust, let trust {
            attributes[.backgroundColor] = Theme.color(trust).withAlphaComponent(0.28)
        }
        return attributes
    }

    func attributedString(_ doc: Doc, _ ledger: Ledger) -> NSAttributedString {
        let out = NSMutableAttributedString(string: doc.flatText)
        restyle(out, doc, ledger, NSRange(location: 0, length: out.length))
        return out
    }

    /// Set the attributes of `range` of `storage` from the document, which
    /// must hold the same text. Only attributes change.
    func restyle(_ storage: NSMutableAttributedString, _ doc: Doc, _ ledger: Ledger, _ range: NSRange) {
        let from = doc.pos(utf16: range.location)
        let to = doc.pos(utf16: NSMaxRange(range))
        var offset = doc.utf16(of: from)
        let limit = storage.length
        // One run of characters that look the same.
        var run: (start: Int, style: Style, trust: Trust?)?
        storage.beginEditing()
        func close(at end: Int) {
            guard let open = run, end > open.start, end <= limit else { return }
            storage.setAttributes(attributes(style: open.style, trust: open.trust), range: NSRange(location: open.start, length: end - open.start))
        }
        func extend(_ style: Style, _ trust: Trust?, width: Int) {
            if run == nil || run!.style != style || run!.trust != trust {
                close(at: offset)
                run = (offset, style, trust)
            }
            offset += width
        }
        for index in from.block...to.block {
            let cells = doc.blocks[index].cells
            let start = index == from.block ? from.offset : 0
            let end = index == to.block ? to.offset : cells.count
            for cell in cells[start..<end] {
                extend(cell.style, ledger.trust(cell.origin), width: UTF16.width(cell.ch))
            }
            if index < to.block { extend([], nil, width: 1) }
        }
        close(at: offset)
        storage.endEditing()
    }
}
