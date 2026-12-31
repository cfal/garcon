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

    private static func dynamic(_ light: Int, _ dark: Int) -> UIColor {
        UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        }
    }
}
