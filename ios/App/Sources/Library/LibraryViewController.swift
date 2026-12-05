import HTECore
import UIKit
import UniformTypeIdentifiers

/// Every document on the phone, and the exports that have been opened.
final class LibraryViewController: UITableViewController, UIDocumentPickerDelegate {
    private let model = LibraryModel()
    private var fingerprint: String?
    private var importing = false

    private enum Section: Int, CaseIterable {
        case documents, imported, fingerprint
    }

    private enum Row {
        case entry(LibraryEntry)
        case newDocument
        case openExport
        case fingerprint(String)
    }

    init() {
        super.init(style: .insetGrouped)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Human Text Editor"
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.backButtonTitle = "Library"
        let new = UIBarButtonItem(
            image: UIImage(systemName: "square.and.pencil"),
            primaryAction: UIAction { [weak self] _ in self?.newDocument() }
        )
        new.accessibilityLabel = "New Document"
        new.accessibilityIdentifier = "new-document"
        navigationItem.rightBarButtonItem = new
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "cell")
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        reload()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if let problem = model.problem { report(problem) }
    }

    private func reload() {
        model.refresh()
        fingerprint = model.fingerprint
        tableView.reloadData()
    }

    // MARK: Opening

    private func open(_ entry: LibraryEntry, animated: Bool = true) {
        let editor = EditorViewController(entry: entry, library: model.library)
        navigationController?.setViewControllers([self, editor], animated: animated)
    }

    /// Back to the document that was open last time.
    func reopenLastDocument() {
        if let entry = model.lastDocument { open(entry, animated: false) }
    }

    private func newDocument() {
        do {
            open(try model.newDocument())
        } catch {
            report("Could not make a document: \(error.localizedDescription)")
        }
    }

    /// Open an export from somewhere else. If its signature holds a copy is
    /// kept and shown; otherwise the reason is shown and nothing is kept.
    func openExport(at url: URL) {
        guard !importing else { return }
        importing = true
        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.startAnimating()
        navigationItem.leftBarButtonItem = UIBarButtonItem(customView: spinner)
        Task {
            defer {
                importing = false
                navigationItem.leftBarButtonItem = nil
            }
            do {
                let entry = try await model.importExport(at: url)
                tableView.reloadData()
                open(entry)
            } catch {
                report(error.localizedDescription)
            }
        }
    }

    private func pickExport() {
        // `.hte.json` ends in `.json`, which is all the system goes by.
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.json], asCopy: true)
        picker.delegate = self
        present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        if let url = urls.first { openExport(at: url) }
    }

    // MARK: Changing

    private func rename(_ entry: LibraryEntry) {
        promptToRename(entry) { [weak self] name in
            guard let self else { return }
            do {
                try model.rename(entry, to: name)
            } catch {
                report(error.localizedDescription)
            }
            reload()
        }
    }

    private func delete(_ entry: LibraryEntry) {
        let message = entry.kind == .imported
            ? "Only the copy kept on this phone is deleted, never the file it came from."
            : "The document, its input records and its recordings are deleted from this phone. This cannot be undone."
        let sheet = UIAlertController(title: "Delete “\(entry.name)”?", message: message, preferredStyle: .actionSheet)
        sheet.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            guard let self else { return }
            do {
                try model.delete(entry)
            } catch {
                report("Could not delete “\(entry.name)”: \(error.localizedDescription)")
            }
            reload()
        })
        sheet.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        present(sheet, animated: true)
    }

    // MARK: Table

    private func rows(_ section: Int) -> [Row] {
        switch Section(rawValue: section) {
        case .documents:
            let documents = model.documents
            return documents.isEmpty ? [.newDocument] : documents.map(Row.entry)
        case .imported:
            return model.imported.map(Row.entry) + [.openExport]
        case .fingerprint:
            return fingerprint.map { [.fingerprint($0)] } ?? []
        case nil:
            return []
        }
    }

    override func numberOfSections(in tableView: UITableView) -> Int {
        Section.allCases.count
    }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        rows(section).count
    }

    override func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? {
        switch Section(rawValue: section) {
        case .documents: return "Documents"
        case .imported: return "Imported"
        default: return nil
        }
    }

    override func tableView(_ tableView: UITableView, titleForFooterInSection section: Int) -> String? {
        switch Section(rawValue: section) {
        case .imported:
            return "Exports are other people's signed documents, or your own from another device. They open read-only."
        case .fingerprint where fingerprint != nil:
            return "Every export from this phone is signed with this key. Share the fingerprint somewhere the file does not travel, for readers to compare."
        default:
            return nil
        }
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: "cell", for: indexPath)
        var content = cell.defaultContentConfiguration()
        cell.accessoryType = .none
        cell.selectionStyle = .default
        cell.accessibilityIdentifier = nil
        switch rows(indexPath.section)[indexPath.row] {
        case .entry(let entry):
            content.text = entry.name
            content.image = UIImage(systemName: entry.kind == .document ? "doc.text" : "lock.doc")
            cell.accessoryType = .disclosureIndicator
        case .newDocument:
            content.text = "New Document"
            content.image = UIImage(systemName: "square.and.pencil")
            content.textProperties.color = tableView.tintColor
        case .openExport:
            content.text = "Open Export…"
            content.image = UIImage(systemName: "square.and.arrow.down")
            content.textProperties.color = tableView.tintColor
            cell.accessibilityIdentifier = "open-export"
        case .fingerprint(let fingerprint):
            content = UIListContentConfiguration.valueCell()
            content.text = "Your fingerprint"
            content.secondaryText = fingerprint
            content.secondaryTextProperties.font = UI.font(.footnote, monospaced: true)
            content.prefersSideBySideTextAndSecondaryText = false
            cell.selectionStyle = .none
        }
        cell.contentConfiguration = content
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        switch rows(indexPath.section)[indexPath.row] {
        case .entry(let entry): open(entry)
        case .newDocument: newDocument()
        case .openExport: pickExport()
        case .fingerprint: break
        }
    }

    /// Press and hold a row for what can be done with it.
    override func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        guard case .entry(let entry) = rows(indexPath.section)[indexPath.row] else { return nil }
        return UIContextMenuConfiguration(actionProvider: { [weak self] _ in
            UIMenu(children: [
                UIAction(title: "Rename…", image: UIImage(systemName: "pencil")) { _ in self?.rename(entry) },
                UIAction(title: "Delete…", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in self?.delete(entry) },
            ])
        })
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard case .entry(let entry) = rows(indexPath.section)[indexPath.row] else { return nil }
        let delete = UIContextualAction(style: .destructive, title: "Delete") { [weak self] _, _, done in
            // Not done: nothing is deleted until the sheet is answered, and
            // saying otherwise would take the row out of the table now.
            self?.delete(entry)
            done(false)
        }
        delete.image = UIImage(systemName: "trash")
        let rename = UIContextualAction(style: .normal, title: "Rename") { [weak self] _, _, done in
            self?.rename(entry)
            done(true)
        }
        rename.image = UIImage(systemName: "pencil")
        rename.backgroundColor = tableView.tintColor
        let configuration = UISwipeActionsConfiguration(actions: [delete, rename])
        configuration.performsFirstActionWithFullSwipe = false
        return configuration
    }
}
