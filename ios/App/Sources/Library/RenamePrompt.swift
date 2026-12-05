import HTECore
import UIKit

extension UIViewController {
    /// Ask for a new name for a document or an import. `rename` is called
    /// with what was typed; whether it can be used is for it to say.
    func promptToRename(_ entry: LibraryEntry, rename: @escaping (String) -> Void) {
        let alert = UIAlertController(
            title: entry.kind == .document ? "Rename Document" : "Rename Import", message: nil, preferredStyle: .alert
        )
        alert.addTextField { field in
            field.text = entry.name
            field.placeholder = "Name"
            field.autocapitalizationType = .sentences
            field.clearButtonMode = .always
            field.returnKeyType = .done
            field.accessibilityIdentifier = "rename-field"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        let confirm = UIAlertAction(title: "Rename", style: .default) { [weak alert] _ in
            rename(alert?.textFields?.first?.text ?? "")
        }
        alert.addAction(confirm)
        alert.preferredAction = confirm
        present(alert, animated: true)
    }

    /// Say that something went wrong.
    func report(_ problem: String) {
        let alert = UIAlertController(title: "Human Text Editor", message: problem, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .cancel))
        (presentedViewController ?? self).present(alert, animated: true)
    }
}
