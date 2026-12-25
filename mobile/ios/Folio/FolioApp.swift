import UIKit
import UniformTypeIdentifiers
import WebKit

/// Custom `WKURLSchemeHandler` serving Folio's compiled Rust WebAssembly, bundled typography,
/// and spellcheck FST dictionary directly from `Bundle.main/web/` over `folio-app://localhost/`.
final class FolioBundleSchemeHandler: NSObject, WKURLSchemeHandler {
    static let scheme = "folio-app"

    func webView(_ webView: WKWebView, start urlSchemeTask: any WKURLSchemeTask) {
        guard let url = urlSchemeTask.request.url else {
            urlSchemeTask.didFailWithError(URLError(.badURL))
            return
        }

        var rawPath = url.path
        if rawPath.isEmpty || rawPath == "/" {
            rawPath = "/index.html"
        }
        let rel = rawPath.hasPrefix("/") ? String(rawPath.dropFirst()) : rawPath
        if rel.contains("..") {
            urlSchemeTask.didFailWithError(URLError(.noPermissionsToReadFile))
            return
        }

        guard let webRoot = Bundle.main.resourceURL?.appendingPathComponent("web", isDirectory: true) else {
            urlSchemeTask.didFailWithError(URLError(.fileDoesNotExist))
            return
        }
        let fileURL = webRoot.appendingPathComponent(rel)
        guard let data = try? Data(contentsOf: fileURL) else {
            let notFound = HTTPURLResponse(
                url: url,
                statusCode: 404,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "text/plain; charset=utf-8"]
            )!
            urlSchemeTask.didReceive(notFound)
            urlSchemeTask.didReceive(Data("Not Found".utf8))
            urlSchemeTask.didFinish()
            return
        }

        let mime = Self.mimeType(for: rel)
        let headers: [String: String] = [
            "Content-Type": mime,
            "Content-Length": "\(data.count)",
            "Access-Control-Allow-Origin": "*",
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
            "Cache-Control": "no-cache",
        ]
        let response = HTTPURLResponse(
            url: url,
            statusCode: 200,
            httpVersion: "HTTP/1.1",
            headerFields: headers
        )!
        urlSchemeTask.didReceive(response)
        urlSchemeTask.didReceive(data)
        urlSchemeTask.didFinish()
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: any WKURLSchemeTask) {}

    private static func mimeType(for path: String) -> String {
        let lower = (path as NSString).pathExtension.lowercased()
        switch lower {
        case "html": return "text/html; charset=utf-8"
        case "js", "mjs": return "text/javascript; charset=utf-8"
        case "wasm": return "application/wasm"
        case "css": return "text/css; charset=utf-8"
        case "json", "webmanifest": return "application/json; charset=utf-8"
        case "svg": return "image/svg+xml"
        case "png": return "image/png"
        case "ttf": return "font/ttf"
        case "otf": return "font/otf"
        case "ttc": return "font/collection"
        case "woff2": return "font/woff2"
        default: return "application/octet-stream"
        }
    }
}

/// Root iOS and iPadOS view controller hosting Folio's WASM + WebGPU/WebGL2 surface with
/// native `UIDocumentPickerViewController` file open/export, `UIPasteboard` clipboard sync,
/// status bar styling, and Dynamic Island / Home Indicator / QuickType keyboard inset sync.
final class FolioWebViewController: UIViewController, WKScriptMessageHandler, WKNavigationDelegate, UIDocumentPickerDelegate {
    private var webView: WKWebView!
    private var isDarkTheme = false
    private var keyboardBottomInset: CGFloat = 0
    private var pendingExportTempURL: URL?
    private var isPickingForOpen = false

    override var preferredStatusBarStyle: UIStatusBarStyle {
        isDarkTheme ? .lightContent : .darkContent
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        let paperBg = UIColor(red: 0.980, green: 0.976, blue: 0.965, alpha: 1.0)
        view.backgroundColor = paperBg

        let config = WKWebViewConfiguration()
        config.setURLSchemeHandler(FolioBundleSchemeHandler(), forURLScheme: FolioBundleSchemeHandler.scheme)
        config.userContentController.add(self, name: "folioNative")
        config.allowsInlineMediaPlayback = true
        if #available(iOS 14.0, *) {
            config.defaultWebpagePreferences.allowsContentJavaScript = true
        }

        webView = WKWebView(frame: view.bounds, configuration: config)
        webView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        webView.isOpaque = false
        webView.backgroundColor = paperBg
        webView.scrollView.backgroundColor = paperBg
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.bounces = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.allowsBackForwardNavigationGestures = false
        webView.navigationDelegate = self
        if #available(iOS 16.4, *) {
            webView.isInspectable = true
        }

        view.addSubview(webView)

        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleKeyboardFrame(_:)),
            name: UIResponder.keyboardWillChangeFrameNotification,
            object: nil
        )
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleKeyboardHide(_:)),
            name: UIResponder.keyboardWillHideNotification,
            object: nil
        )

        if let startURL = URL(string: "\(FolioBundleSchemeHandler.scheme)://localhost/index.html") {
            webView.load(URLRequest(url: startURL))
        }
    }

    override func viewSafeAreaInsetsDidChange() {
        super.viewSafeAreaInsetsDidChange()
        pushNativeInsetsToWeb()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        pushNativeInsetsToWeb()
    }

    @objc private func handleKeyboardFrame(_ note: Notification) {
        guard let userInfo = note.userInfo,
              let endFrameVal = userInfo[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue else {
            return
        }
        let endFrameInView = view.convert(endFrameVal.cgRectValue, from: nil)
        let overlap = max(0, view.bounds.maxY - endFrameInView.minY)
        keyboardBottomInset = overlap
        pushNativeInsetsToWeb()
    }

    @objc private func handleKeyboardHide(_ note: Notification) {
        keyboardBottomInset = 0
        pushNativeInsetsToWeb()
    }

    private func pushNativeInsetsToWeb() {
        guard webView != nil else { return }
        let safe = view.safeAreaInsets
        let js = String(
            format: "if (window.__folioSetNativeInsets) { window.__folioSetNativeInsets({top:%.1f,right:%.1f,bottom:%.1f,left:%.1f,imeBottom:%.1f}); }",
            safe.top,
            safe.right,
            safe.bottom,
            safe.left,
            keyboardBottomInset
        )
        webView.evaluateJavaScript(js, completionHandler: nil)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        pushNativeInsetsToWeb()
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "folioNative",
              let body = message.body as? [String: Any],
              let action = body["action"] as? String else {
            return
        }

        switch action {
        case "requestInsets":
            pushNativeInsetsToWeb()
        case "hideKeyboard":
            webView.endEditing(true)
        case "openFile":
            presentOpenPicker()
        case "saveFile":
            let name = (body["name"] as? String) ?? "Untitled.md"
            let b64 = (body["base64"] as? String) ?? ""
            if let data = Data(base64Encoded: b64) {
                presentSavePicker(suggestedName: name, data: data)
            }
        case "writeClipboard":
            if let text = body["text"] as? String {
                UIPasteboard.general.string = text
            }
        case "setTheme":
            if let dark = body["dark"] as? Bool {
                isDarkTheme = dark
                setNeedsStatusBarAppearanceUpdate()
            }
            if let hex = body["background"] as? String, let col = Self.color(fromHex: hex) {
                view.backgroundColor = col
                webView.backgroundColor = col
                webView.scrollView.backgroundColor = col
            }
        default:
            break
        }
    }

    private func presentOpenPicker() {
        isPickingForOpen = true
        let types: [UTType] = [
            UTType(filenameExtension: "md") ?? .plainText,
            UTType(filenameExtension: "fountain") ?? .plainText,
            UTType(filenameExtension: "fdx") ?? .xml,
            .plainText,
            .data,
        ]
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: true)
        picker.delegate = self
        picker.allowsMultipleSelection = false
        present(picker, animated: true)
    }

    private func presentSavePicker(suggestedName: String, data: Data) {
        isPickingForOpen = false
        let cleanName = (suggestedName as NSString).lastPathComponent
        let safeName = cleanName.isEmpty ? "Untitled.md" : cleanName
        let tempURL = FileManager.default.temporaryDirectory.appendingPathComponent(safeName)
        do {
            try data.write(to: tempURL, options: .atomic)
            pendingExportTempURL = tempURL
            let picker = UIDocumentPickerViewController(forExporting: [tempURL], asCopy: true)
            picker.delegate = self
            present(picker, animated: true)
        } catch {
            pendingExportTempURL = nil
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        if isPickingForOpen {
            guard let first = urls.first, let data = try? Data(contentsOf: first) else {
                deliverPickedFile(name: nil, base64: nil)
                return
            }
            deliverPickedFile(name: first.lastPathComponent, base64: data.base64EncodedString())
        } else {
            cleanupTempExport()
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        if isPickingForOpen {
            deliverPickedFile(name: nil, base64: nil)
        } else {
            cleanupTempExport()
        }
    }

    private func deliverPickedFile(name: String?, base64: String?) {
        if let name, let base64 {
            let escapedName = name.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"")
            let js = "if (window.__folioDeliverNativePickedFile) { window.__folioDeliverNativePickedFile(\"\(escapedName)\", \"\(base64)\"); }"
            webView.evaluateJavaScript(js, completionHandler: nil)
        } else {
            webView.evaluateJavaScript("if (window.__folioDeliverNativePickedFile) { window.__folioDeliverNativePickedFile(null, null); }", completionHandler: nil)
        }
    }

    func openExternalFileURL(_ url: URL) {
        let accessed = url.startAccessingSecurityScopedResource()
        defer {
            if accessed {
                url.stopAccessingSecurityScopedResource()
            }
        }
        guard let data = try? Data(contentsOf: url) else { return }
        let name = url.lastPathComponent.isEmpty ? "Document.md" : url.lastPathComponent
        let escapedName = name
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        let b64 = data.base64EncodedString()
        let js = "if (window.__folioOpenExternalBytes) { window.__folioOpenExternalBytes(\"\(escapedName)\", \"\(b64)\"); }"
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { [weak self] in
            self?.webView?.evaluateJavaScript(js, completionHandler: nil)
        }
    }

    private func cleanupTempExport() {
        if let url = pendingExportTempURL {
            try? FileManager.default.removeItem(at: url)
            pendingExportTempURL = nil
        }
    }

    private static func color(fromHex raw: String) -> UIColor? {
        var hex = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if hex.hasPrefix("#") {
            hex.removeFirst()
        }
        guard hex.count == 6, let val = UInt64(hex, radix: 16) else { return nil }
        return UIColor(
            red: CGFloat((val >> 16) & 0xFF) / 255.0,
            green: CGFloat((val >> 8) & 0xFF) / 255.0,
            blue: CGFloat(val & 0xFF) / 255.0,
            alpha: 1.0
        )
    }
}

final class FolioSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }
        let win = UIWindow(windowScene: windowScene)
        let controller = FolioWebViewController()
        win.rootViewController = controller
        win.makeKeyAndVisible()
        self.window = win
        if let urlContext = connectionOptions.urlContexts.first {
            controller.openExternalFileURL(urlContext.url)
        }
    }

    func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) {
        guard let url = URLContexts.first?.url,
              let controller = window?.rootViewController as? FolioWebViewController else {
            return
        }
        controller.openExternalFileURL(url)
    }
}

@main
final class FolioIosAppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        true
    }

    func application(
        _ application: UIApplication,
        configurationForConnecting connectingSceneSession: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let config = UISceneConfiguration(
            name: "Default Configuration",
            sessionRole: connectingSceneSession.role
        )
        config.delegateClass = FolioSceneDelegate.self
        return config
    }
}
