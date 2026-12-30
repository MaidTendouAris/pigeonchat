use crate::{
    view::{BLUE, BLUE_BG, avatar},
    workspace::{FollowUp, Workspace},
};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::*;
use image::{Frame, ImageFormat, ImageReader, Limits, RgbaImage, imageops::FilterType};
use pigeon_protocol::{AVATAR_EDGE, Avatar, Command, Member, MemberId};
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

#[derive(Default)]
pub struct Avatars(HashMap<MemberId, (Avatar, Arc<RenderImage>)>);

impl Avatars {
    pub fn update(&mut self, members: &[Member]) {
        self.0.retain(|id, (avatar, _)| {
            members
                .iter()
                .any(|member| member.id == *id && member.avatar.as_ref() == Some(avatar))
        });
        for member in members {
            if let Some(avatar) = &member.avatar
                && !self.0.contains_key(&member.id)
                && let Some(image) = render_avatar(avatar)
            {
                self.0
                    .insert(member.id.clone(), (avatar.clone(), Arc::new(image)));
            }
        }
    }

    pub fn image(&self, member: &Member, size: f32) -> Option<AnyElement> {
        let (_, image) = self.0.get(&member.id)?;
        Some(
            img(image.clone())
                .size(px(size))
                .flex_shrink_0()
                .rounded_full()
                .into_any_element(),
        )
    }

    pub fn member(&self, member: &Member, size: f32) -> AnyElement {
        self.image(member, size)
            .unwrap_or_else(|| avatar(&member.name, BLUE_BG, BLUE, size).into_any_element())
    }
}

fn render_avatar(avatar: &Avatar) -> Option<RenderImage> {
    let rgb = avatar.decode_rgb()?;
    let bgra: Vec<_> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 255])
        .collect();
    let buffer = RgbaImage::from_raw(AVATAR_EDGE, AVATAR_EDGE, bgra)?;
    Some(RenderImage::new(vec![Frame::new(buffer)]))
}

impl Workspace {
    pub fn choose_avatar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_image(false, window, cx)
    }
    pub(crate) fn pick_image(&mut self, bot: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.snapshot.as_ref().filter(|state| state.member_tools) else {
            return;
        };
        let me = state.me.clone();
        let addr = self.profile.address.clone();
        let pin = self.profile.pins.get(&addr).cloned();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(crate::i18n::tr("选择 PNG、JPEG 或 WebP 头像").into()),
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    executor.spawn(async move { import_avatar(&path) }).await
                }
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => Err(error),
            };
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.profile.address != addr
                    || this.profile.pins.get(&addr) != pin.as_ref()
                    || !this
                        .snapshot
                        .as_ref()
                        .is_some_and(|state| state.member_tools && state.me == me)
                {
                    return;
                }
                match result {
                    Ok(avatar) if bot => this.bot.grant.avatar = Some(avatar),
                    Ok(avatar) => this.request(
                        Command::SetAvatar {
                            avatar: Some(avatar),
                        },
                        Some(FollowUp::Generic),
                    ),
                    Err(error) => this.inform(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn import_avatar(path: &Path) -> Result<Avatar> {
    const MAX_FILE: u64 = 12 * 1024 * 1024;
    let mut data = Vec::new();
    File::open(path)
        .context(crate::i18n::tr("无法打开头像文件"))?
        .take(MAX_FILE + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= MAX_FILE,
        crate::i18n::tr("头像图片须小于 12 MiB")
    );
    let format =
        image::guess_format(&data).context(crate::i18n::tr("请选择 PNG、JPEG 或 WebP 图片"))?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ),
        crate::i18n::tr("请选择 PNG、JPEG 或 WebP 图片")
    );
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let source = reader
        .decode()
        .context(crate::i18n::tr("无法读取头像（宽高应在 4096 像素以内）"))?;
    let thumbnail = source
        .resize_to_fill(AVATAR_EDGE, AVATAR_EDGE, FilterType::Triangle)
        .to_rgba8();
    let rgb: Vec<_> = thumbnail
        .pixels()
        .flat_map(|pixel| {
            let alpha = u16::from(pixel[3]);
            [0, 1, 2].map(|channel| {
                ((u16::from(pixel[channel]) * alpha + 249 * (255 - alpha)) / 255) as u8
            })
        })
        .collect();
    Avatar::from_rgb(&rgb).context(crate::i18n::tr("无法生成头像"))
}
