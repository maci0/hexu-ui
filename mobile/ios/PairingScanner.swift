import SwiftUI
import UIKit
import VisionKit

struct PairingScanner: UIViewControllerRepresentable {
    enum ScanError: Error { case unavailable }

    let validate: (String) -> Bool
    let onInvalidCode: () -> Void
    let onClearInvalid: () -> Void
    let finish: (Result<String, ScanError>) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            validate: validate,
            onInvalidCode: onInvalidCode,
            onClearInvalid: onClearInvalid,
            finish: finish
        )
    }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            isHighlightingEnabled: true
        )
        scanner.view.backgroundColor = .black
        let coordinator = context.coordinator
        scanner.delegate = coordinator
        DispatchQueue.main.async {
            guard !coordinator.finished, !scanner.isScanning else { return }
            do { try scanner.startScanning() }
            catch { coordinator.complete(.failure(.unavailable), scanner: scanner) }
        }
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        coordinator.finished = true
        if scanner.isScanning {
            scanner.stopScanning()
        }
    }

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let validate: (String) -> Bool
        let onInvalidCode: () -> Void
        let onClearInvalid: () -> Void
        let finish: (Result<String, ScanError>) -> Void
        var finished = false
        private var lastInvalidPayload = ""

        init(
            validate: @escaping (String) -> Bool,
            onInvalidCode: @escaping () -> Void,
            onClearInvalid: @escaping () -> Void,
            finish: @escaping (Result<String, ScanError>) -> Void
        ) {
            self.validate = validate
            self.onInvalidCode = onInvalidCode
            self.onClearInvalid = onClearInvalid
            self.finish = finish
        }

        func complete(_ result: Result<String, ScanError>, scanner: DataScannerViewController) {
            guard !finished else { return }
            finished = true
            if scanner.isScanning {
                scanner.stopScanning()
            }
            finish(result)
        }

        private func handle(_ items: [RecognizedItem], scanner: DataScannerViewController) {
            guard !finished else { return }
            for item in items {
                guard case .barcode(let barcode) = item,
                      let raw = barcode.payloadStringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
                      !raw.isEmpty
                else { continue }
                if validate(raw) {
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    complete(.success(raw), scanner: scanner)
                    return
                }
                if raw != lastInvalidPayload {
                    lastInvalidPayload = raw
                    UINotificationFeedbackGenerator().notificationOccurred(.warning)
                    onInvalidCode()
                }
            }
        }

        func dataScanner(
            _ scanner: DataScannerViewController,
            didAdd addedItems: [RecognizedItem],
            allItems: [RecognizedItem]
        ) {
            handle(addedItems, scanner: scanner)
        }

        func dataScanner(
            _ scanner: DataScannerViewController,
            didRemove removedItems: [RecognizedItem],
            allItems: [RecognizedItem]
        ) {
            guard !finished, allItems.isEmpty, !lastInvalidPayload.isEmpty else { return }
            lastInvalidPayload = ""
            onClearInvalid()
        }

        func dataScanner(_ scanner: DataScannerViewController, didTapOn item: RecognizedItem) {
            handle([item], scanner: scanner)
        }

        func dataScanner(
            _ scanner: DataScannerViewController,
            becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable
        ) {
            complete(.failure(.unavailable), scanner: scanner)
        }
    }
}
