import UIKit

/// Small pieces the screens are put together from.
enum UI {
    static func font(_ style: UIFont.TextStyle, weight: UIFont.Weight? = nil, monospaced: Bool = false) -> UIFont {
        let base = UIFont.preferredFont(forTextStyle: style)
        if monospaced {
            return UIFont.monospacedSystemFont(ofSize: base.pointSize, weight: weight ?? .regular)
        }
        guard let weight else { return base }
        return UIFont.systemFont(ofSize: base.pointSize, weight: weight)
    }

    /// A label that wraps.
    static func label(_ text: String, font: UIFont = UI.font(.footnote), color: UIColor = .label) -> UILabel {
        let label = UILabel()
        label.text = text
        label.font = font
        label.textColor = color
        label.numberOfLines = 0
        return label
    }

    static func stack(_ axis: NSLayoutConstraint.Axis, spacing: CGFloat, alignment: UIStackView.Alignment = .fill, _ views: [UIView]) -> UIStackView {
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = axis
        stack.spacing = spacing
        stack.alignment = alignment
        return stack
    }

    /// A small bordered button.
    static func button(_ title: String, identifier: String? = nil, action: @escaping () -> Void) -> UIButton {
        var configuration = UIButton.Configuration.gray()
        configuration.title = title
        configuration.buttonSize = .small
        let button = UIButton(configuration: configuration, primaryAction: UIAction { _ in action() })
        button.accessibilityIdentifier = identifier
        button.setContentHuggingPriority(.required, for: .horizontal)
        return button
    }

    /// A filled circle, for a legend.
    static func dot(_ color: UIColor, size: CGFloat = 8) -> UIView {
        let dot = UIView()
        dot.backgroundColor = color
        dot.layer.cornerRadius = size / 2
        dot.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([dot.widthAnchor.constraint(equalToConstant: size), dot.heightAnchor.constraint(equalToConstant: size)])
        return dot
    }

    /// Something that takes up the slack in a row.
    static func spacer() -> UIView {
        let view = UIView()
        view.setContentHuggingPriority(.defaultLow - 1, for: .horizontal)
        view.setContentCompressionResistancePriority(.defaultLow - 1, for: .horizontal)
        return view
    }

    static func hairline() -> UIView {
        let line = UIView()
        line.backgroundColor = .separator
        line.translatesAutoresizingMaskIntoConstraints = false
        line.heightAnchor.constraint(equalToConstant: 1 / UIScreen.main.scale).isActive = true
        return line
    }

    /// `view` inside a rounded box.
    static func boxed(_ view: UIView, padding: CGFloat = 8) -> UIView {
        let box = UIView()
        box.backgroundColor = .secondarySystemGroupedBackground
        box.layer.cornerRadius = 6
        view.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(view)
        NSLayoutConstraint.activate([
            view.topAnchor.constraint(equalTo: box.topAnchor, constant: padding),
            view.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -padding),
            view.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: padding),
            view.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -padding),
        ])
        return box
    }
}

/// Lays its subviews out in rows of equal squares, wrapping at its width.
final class FlowView: UIView {
    var itemSize: CGFloat = 28
    var spacing: CGFloat = 3
    private var measuredWidth: CGFloat = 0

    private func arrange(width: CGFloat, apply: Bool) -> CGFloat {
        guard !subviews.isEmpty else { return 0 }
        let perRow = max(Int((width + spacing) / (itemSize + spacing)), 1)
        if apply {
            for (index, view) in subviews.enumerated() {
                view.frame = CGRect(
                    x: CGFloat(index % perRow) * (itemSize + spacing), y: CGFloat(index / perRow) * (itemSize + spacing),
                    width: itemSize, height: itemSize
                )
            }
        }
        let rows = (subviews.count + perRow - 1) / perRow
        return CGFloat(rows) * (itemSize + spacing) - spacing
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        _ = arrange(width: bounds.width, apply: true)
        if bounds.width != measuredWidth {
            measuredWidth = bounds.width
            invalidateIntrinsicContentSize()
        }
    }

    override var intrinsicContentSize: CGSize {
        CGSize(width: UIView.noIntrinsicMetric, height: arrange(width: measuredWidth > 0 ? measuredWidth : 320, apply: false))
    }
}
