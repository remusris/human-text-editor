//! Colours, following the system light/dark appearance.

use crate::provenance::Trust;
use gpui::{Hsla, WindowAppearance, hsla, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Hsla,
    pub panel: Hsla,
    pub raised: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub accent: Hsla,
    pub selection: Hsla,
    pub caret: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    pub paste: Hsla,
    pub neutral: Hsla,
}

impl Theme {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: rgb(0x191919).into(),
            panel: rgb(0x202020).into(),
            raised: rgb(0x2a2a2a).into(),
            border: rgb(0x333333).into(),
            text: rgb(0xe6e6e4).into(),
            muted: rgb(0x9b9a97).into(),
            faint: rgb(0x5a5a58).into(),
            hover: rgb(0x2c2c2c).into(),
            active: rgb(0x37373a).into(),
            accent: rgb(0x529cca).into(),
            selection: hsla(207. / 360., 0.6, 0.55, 0.35),
            caret: rgb(0xe6e6e4).into(),
            ok: rgb(0x4dab9a).into(),
            warn: rgb(0xd9a441).into(),
            bad: rgb(0xe5675f).into(),
            paste: rgb(0xa78bda).into(),
            neutral: rgb(0x7f7f7c).into(),
        }
    }

    pub fn light() -> Self {
        Self {
            bg: rgb(0xffffff).into(),
            panel: rgb(0xf7f7f5).into(),
            raised: rgb(0xffffff).into(),
            border: rgb(0xe3e2de).into(),
            text: rgb(0x37352f).into(),
            muted: rgb(0x787774).into(),
            faint: rgb(0xb4b3ae).into(),
            hover: rgb(0xefefed).into(),
            active: rgb(0xe3e2de).into(),
            accent: rgb(0x2383e2).into(),
            selection: hsla(210. / 360., 0.75, 0.55, 0.28),
            caret: rgb(0x37352f).into(),
            ok: rgb(0x0f7b6c).into(),
            warn: rgb(0xb7791f).into(),
            bad: rgb(0xd44c47).into(),
            paste: rgb(0x7a54c7).into(),
            neutral: rgb(0x91918e).into(),
        }
    }

    /// The colour that stands for a provenance judgement everywhere in the UI.
    pub fn trust(&self, trust: Trust) -> Hsla {
        match trust {
            Trust::Hardware => self.ok,
            Trust::Unverified => self.warn,
            Trust::Pending => self.neutral,
            Trust::Synthetic => self.bad,
            Trust::Pasted => self.paste,
            Trust::NoKeyEvent => self.bad,
            Trust::Touch => self.accent,
            Trust::Unknown => self.neutral,
        }
    }
}
