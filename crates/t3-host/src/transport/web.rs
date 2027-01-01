//! The operator selects a trusted build. Never publish the enclosing checkout.
use super::{Error, Stream, oauth, write_head};
use futures_lite::AsyncWriteExt;
use globe_core::workspace_files::{open_physical_root, open_relative};
use rustix::fs::{Mode, OFlags, openat};
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const HTML: &str = "text/html; charset=utf-8";
const MAX_ASSET: u64 = 64 * 1024 * 1024;
const MAX_HTML: u64 = 1024 * 1024;

pub(crate) struct WebApp {
    path: PathBuf,
    root: File,
}

impl WebApp {
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        if !directory.is_absolute() || !directory.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = directory.canonicalize()?;
        let root = open_physical_root(&path)?;
        Asset::open(&root, "index.html", HTML, false)?;
        let build = Self { path, root };
        build.assets()?;
        Ok(build)
    }

    // A rebuild can replace the complete assets directory. Always resolve it
    // under the originally approved folder, without following replacements
    // that are symbolic links.
    fn assets(&self) -> io::Result<File> {
        openat(
            &self.root,
            "assets",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from)
    }

    pub(crate) fn check_profile(&self, profile: &Path) -> io::Result<()> {
        let profile = profile.canonicalize()?;
        if self.path.starts_with(&profile) || profile.starts_with(&self.path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Keep the web build separate from the Globe ADE profile.",
            ));
        }
        Ok(())
    }

    pub(super) fn serve(&self, target: &str, head: bool) -> Result<Asset, Error> {
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let raw = path.strip_prefix('/').ok_or(Error::Missing)?;
        let mut relative = String::new();
        if !raw.is_empty() {
            for segment in raw.strip_suffix('/').unwrap_or(raw).split('/') {
                let name = oauth::decode_component(segment, false).map_err(|_| Error::Missing)?;
                if name.starts_with('.') || name.contains(['/', '\\', '%', '?', '#']) {
                    return Err(Error::Missing);
                }
                if !relative.is_empty() {
                    relative.push('/');
                }
                relative.push_str(&name);
            }
        }
        match relative.split('/').next() {
            Some("api" | "ws" | "oauth" | "mcp") => return Err(Error::Missing),
            Some("assets") => {
                let name = relative.strip_prefix("assets/").ok_or(Error::Missing)?;
                let media = asset_type(name)
                    .filter(|_| !path.ends_with('/'))
                    .ok_or(Error::Missing)?;
                return self
                    .assets()
                    .and_then(|assets| Asset::open(&assets, name, media, head))
                    .map_err(|_| Error::Missing);
            }
            _ => {}
        }
        if !relative.contains('.') {
            return Asset::open(&self.root, "index.html", HTML, head).map_err(|_| Error::Missing);
        }
        if path.ends_with('/') {
            return Err(Error::Missing);
        }
        let media = match relative.as_str() {
            "index.html" | "epub-preview.html" => HTML,
            "manifest.webmanifest" => "application/manifest+json",
            "third-party-licenses.json" => "application/json",
            "favicon.ico" => "image/x-icon",
            "apple-touch-icon.png"
            | "favicon-16x16.png"
            | "favicon-32x32.png"
            | "icon-192x192.png"
            | "icon-512x512.png" => "image/png",
            _ => return Err(Error::Missing),
        };
        Asset::open(&self.root, &relative, media, head).map_err(|_| Error::Missing)
    }
}

fn asset_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "bcmap" | "pfb" => "application/octet-stream",
        "zst" => "application/zstd",
        "glb" => "model/gltf-binary",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

pub(super) struct Asset {
    file: File,
    length: u64,
    media: &'static str,
    head: bool,
}

impl Asset {
    fn open(root: &File, name: &str, media: &'static str, head: bool) -> io::Result<Self> {
        let file = open_relative(root, Path::new(name))?;
        let info = file.metadata()?;
        let limit = if media == HTML { MAX_HTML } else { MAX_ASSET };
        if info.nlink() != 1 || info.len() > limit || (media == HTML && info.len() == 0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            file,
            length: info.len(),
            media,
            head,
        })
    }

    pub(super) async fn send(self, socket: &mut Stream) -> io::Result<()> {
        let headers = "Cross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: frame-ancestors 'none'\r\nX-Frame-Options: DENY\r\n";
        write_head(socket, "200 OK", headers, self.media, self.length).await?;
        if !self.head {
            let mut file = self.file.take(self.length);
            let mut buffer = vec![0; 64 * 1024];
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                socket.write_all(&buffer[..read]).await?;
            }
        }
        Ok(())
    }
}
