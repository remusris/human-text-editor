import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _ application: UIApplication, configurationForConnecting session: UISceneSession, options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: "Default", sessionRole: session.role)
        configuration.delegateClass = SceneDelegate.self
        return configuration
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private var library: LibraryViewController?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let library = LibraryViewController()
        self.library = library
        let window = UIWindow(windowScene: scene)
        window.tintColor = Theme.accent
        window.rootViewController = UINavigationController(rootViewController: library)
        window.makeKeyAndVisible()
        self.window = window

        if let url = options.urlContexts.first?.url {
            library.openExport(at: url)
        } else {
            library.reopenLastDocument()
        }
    }

    /// "Open in Human Text Editor" from Files, AirDrop or Mail.
    func scene(_ scene: UIScene, openURLContexts contexts: Set<UIOpenURLContext>) {
        if let url = contexts.first?.url { library?.openExport(at: url) }
    }
}
