//! The default limits of the images a decisions request may name by address.

use litellm_app::platform::decisions::ImageFetchLimits;

#[test]
fn image_fetch_limits_default_to_eight_images_of_ten_mib_and_twenty_mib_in_all() {
    assert_eq!(
        ImageFetchLimits::default(),
        ImageFetchLimits {
            max_images: 8,
            max_image_bytes: 10 * 1024 * 1024,
            max_total_bytes: 20 * 1024 * 1024,
        }
    );
}
