import UIKit

@MainActor
enum ChooserTheme {
    static let background = dynamic(0xf4f6f9, 0x141719)
    static let accent = dynamic(0x096b4b, 0x82d8b0)
    static let accentText = dynamic(0xffffff, 0x10271e)

    private static func dynamic(_ light: Int, _ dark: Int) -> UIColor {
        UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        }
    }
}
