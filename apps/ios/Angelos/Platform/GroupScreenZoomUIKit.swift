#if canImport(UIKit)
import SwiftUI
import UIKit

struct GroupScreenZoomView: UIViewRepresentable {
    let picture: CGImage?

    func makeUIView(context: Context) -> GroupScreenScrollView {
        GroupScreenScrollView(frame: .zero)
    }

    func updateUIView(_ view: GroupScreenScrollView, context: Context) {
        view.show(picture)
    }
}

/// UIKit keeps the part under the fingers in view when pinching. The gestures only move the image.
final class GroupScreenScrollView: UIScrollView, UIScrollViewDelegate {
    private let pictureView = UIImageView()
    private var viewport = CGSize.zero
    /// The picture last set, so an unchanged one is not decoded into a new `UIImage` again.
    private var shown: CGImage?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        contentInsetAdjustmentBehavior = .never
        minimumZoomScale = 1
        maximumZoomScale = 6
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        delegate = self
        pictureView.contentMode = .scaleAspectFit
        addSubview(pictureView)
        let reset = UITapGestureRecognizer(target: self, action: #selector(resetZoom))
        reset.numberOfTapsRequired = 2
        addGestureRecognizer(reset)
        isAccessibilityElement = true
        accessibilityLabel = "Bot screen"
        accessibilityTraits = [.image, .adjustable]
        accessibilityValue = "100 percent"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Use init(frame:)") }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.size != viewport else { return }
        viewport = bounds.size
        setZoomScale(1, animated: false)
        pictureView.frame = CGRect(origin: .zero, size: viewport)
        contentSize = viewport
        contentOffset = .zero
    }

    func show(_ picture: CGImage?) {
        guard picture !== shown else { return }
        shown = picture
        pictureView.image = picture.map { UIImage(cgImage: $0) }
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { pictureView }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        accessibilityValue = "\(Int(zoomScale * 100)) percent"
    }

    override func accessibilityIncrement() {
        setZoomScale(min(maximumZoomScale, zoomScale * 1.5), animated: true)
    }

    override func accessibilityDecrement() {
        setZoomScale(max(minimumZoomScale, zoomScale / 1.5), animated: true)
    }

    @objc private func resetZoom() {
        setZoomScale(1, animated: true)
    }
}
#endif
