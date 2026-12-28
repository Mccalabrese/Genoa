use crate::kernel_cmdline;

pub(super) fn add_quiet_boot_parameters(
    content: &str,
) -> std::result::Result<Option<String>, String> {
    kernel_cmdline::append_defaults(content, &["quiet", "loglevel=3"])
}
