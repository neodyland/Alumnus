use alumnus_client_core::ssh::RemotePlatform;
use gpui::{Div, prelude::*, px, rgb, svg};
use gpui_kit_assets::IconName;

use crate::ui;

#[derive(Clone, Copy)]
pub(crate) struct PlatformBadge {
    pub label: &'static str,
    background: u32,
    mark: Mark,
}

#[derive(Clone, Copy)]
enum Mark {
    Logo(&'static [u8]),
    Icon(IconName),
}

macro_rules! logo {
    ($file:literal) => {
        Mark::Logo(include_bytes!(concat!(
            "../../assets/platforms/",
            $file,
            ".svg"
        )))
    };
}

impl From<RemotePlatform> for PlatformBadge {
    fn from(platform: RemotePlatform) -> Self {
        use RemotePlatform::*;

        let (label, background, mark) = match platform {
            Debian => ("Debian", 0xcc0051, logo!("debian")),
            Ubuntu => ("Ubuntu", 0xe04b19, logo!("ubuntu")),
            RaspberryPi => ("Raspberry Pi OS", 0xb81a46, logo!("raspberrypi")),
            Alpine => ("Alpine Linux", 0x166081, logo!("alpinelinux")),
            Arch => ("Arch Linux", 0x0876a8, logo!("archlinux")),
            Fedora => ("Fedora", 0x305ca3, logo!("fedora")),
            RedHat => ("Red Hat Enterprise Linux", 0xb81a1a, logo!("redhat")),
            Suse => ("SUSE Linux", 0x21745a, logo!("opensuse")),
            NixOs => ("NixOS", 0x3f649e, logo!("nixos")),
            OpenWrt => ("OpenWrt", 0x14768a, logo!("openwrt")),
            Linux => ("Linux", 0x495771, logo!("linux")),
            Windows => ("Windows", 0x1160a5, Mark::Icon(IconName::LayoutGrid)),
            MacOs => ("macOS", 0x4b5266, logo!("apple")),
            FreeBsd => ("FreeBSD", 0xa92c28, logo!("freebsd")),
            Bsd => ("BSD", 0x55546c, Mark::Icon(IconName::Terminal)),
            RouterOs => ("RouterOS", 0x4f566d, logo!("mikrotik")),
        };
        Self {
            label,
            background,
            mark,
        }
    }
}

impl PlatformBadge {
    pub(crate) fn icon(self) -> Div {
        self.icon_at(ui::RECORD_ICON_SIZE)
    }

    pub(crate) fn icon_at(self, size: f32) -> Div {
        let foreground = ui::ACCENT_TEXT.rgb();
        let mark = match self.mark {
            Mark::Logo(data) => svg()
                .data(data)
                .size(px(size * 0.5))
                .text_color(foreground)
                .into_any_element(),
            Mark::Icon(name) => ui::icon(name, size * 0.5)
                .text_color(foreground)
                .into_any_element(),
        };
        ui::record_icon_frame(size, rgb(self.background)).child(mark)
    }
}
