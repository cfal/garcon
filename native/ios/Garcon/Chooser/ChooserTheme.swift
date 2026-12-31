import UIKit

@MainActor
enum ChooserTheme {
    static let background = dynamic(0xf4f6f9, 0x141719)
    static let text = dynamic(0x20262d, 0xedf0f3)
    static let border = dynamic(0xc5cbd2, 0x50585e)
    static let accent = dynamic(0x096b4b, 0x82d8b0)
    static let accentText = dynamic(0xffffff, 0x10271e)
    static let danger = dynamic(0xae2838, 0xff9ca8)
    static let field = dynamic(0xffffff, 0x20262a)
    static let placeholder = dynamic(0xa9a9a9, 0xa9a9a9)

    static func pressed(_ background: UIColor, foreground: UIColor) -> UIColor {
        UIColor { traits in
            func channels(_ color: UIColor) -> [CGFloat] {
                var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0
                color.resolvedColor(with: traits).getRed(&red, green: &green, blue: &blue, alpha: nil)
                return [red, green, blue]
            }
            let mixed = zip(channels(background), channels(foreground)).map { $0 * 0.85 + $1 * 0.15 }
            return UIColor(red: mixed[0], green: mixed[1], blue: mixed[2], alpha: 1)
        }
    }

    private static func dynamic(_ light: Int, _ dark: Int) -> UIColor {
        UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        }
    }
}
