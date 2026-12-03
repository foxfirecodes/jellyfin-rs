use anyhow::{Context, Result, ensure};
use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    fs::{self, Metadata},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tower::ServiceExt;
use tower_http::services::ServeFile;

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    #[cfg_attr(unix, serde(with = "path_bytes"))]
    pub path: PathBuf,
    version: FileVersion,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
struct FileVersion {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[cfg(unix)]
pub(crate) mod path_bytes {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::{
        ffi::OsString,
        os::unix::ffi::{OsStrExt, OsStringExt},
        path::{Path, PathBuf},
    };

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => serializer.serialize_str(text),
            None => serializer.serialize_bytes(path.as_os_str().as_bytes()),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum EncodedPath {
            Text(String),
            Bytes(Vec<u8>),
        }
        Ok(match EncodedPath::deserialize(deserializer)? {
            EncodedPath::Text(text) => PathBuf::from(text),
            EncodedPath::Bytes(bytes) => PathBuf::from(OsString::from_vec(bytes)),
        })
    }
}

impl FileVersion {
    fn read(metadata: &Metadata) -> Result<Self> {
        ensure!(metadata.is_file(), "media source must be a regular file");
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        // The catalogue indexes regular files under canonical roots without following links.
        ensure!(path.canonicalize()? == path, "media path contains a link");
        let version = FileVersion::read(&fs::metadata(path)?)
            .with_context(|| format!("inspect {}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            version,
        })
    }

    pub fn size(&self) -> u64 {
        self.version.size
    }

    pub fn open_file(&self) -> Result<fs::File> {
        let file = fs::File::open(&self.path)?;
        ensure!(
            FileVersion::read(&file.metadata()?)? == self.version,
            "{} changed before it could be read",
            self.path.display()
        );
        Ok(file)
    }

    pub async fn is_current(&self) -> bool {
        self.snapshot().await.as_ref() == Some(self)
    }

    pub async fn snapshot(&self) -> Option<Self> {
        if tokio::fs::canonicalize(&self.path).await.ok()? != self.path {
            return None;
        }
        let metadata = tokio::fs::metadata(&self.path).await.ok()?;
        Some(Self {
            path: self.path.clone(),
            version: FileVersion::read(&metadata).ok()?,
        })
    }

    pub fn accepts_append(&self, other: &Self) -> bool {
        if self == other {
            return true;
        }
        #[cfg(unix)]
        {
            self.path == other.path
                && self.version.device == other.version.device
                && self.version.inode == other.version.inode
                && self.size() < other.size()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub async fn recording_marker(&self) -> std::io::Result<bool> {
        let mut marker = self.path.as_os_str().to_os_string();
        marker.push(".recording");
        match tokio::fs::symlink_metadata(Path::new(&marker)).await {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn open_recording(&self) -> Result<tokio::fs::File> {
        let file = tokio::fs::File::open(&self.path).await?;
        let opened = Self {
            path: self.path.clone(),
            version: FileVersion::read(&file.metadata().await?)?,
        };
        ensure!(
            self.accepts_append(&opened),
            "recording changed while opening"
        );
        Ok(file)
    }

    pub async fn serve(&self, method: Method, mut headers: HeaderMap) -> Response {
        if !self.is_current().await {
            return StatusCode::CONFLICT.into_response();
        }
        // Different versions can have the same Last-Modified date at this URL.
        headers.remove(header::IF_MODIFIED_SINCE);
        if headers.remove(header::IF_RANGE).is_some() {
            headers.remove(header::RANGE);
        }
        let mut response = serve_file(self.path.clone(), method, headers).await;
        if !self.is_current().await {
            return StatusCode::CONFLICT.into_response();
        }
        let response_headers = response.headers_mut();
        response_headers.remove(header::LAST_MODIFIED);
        response_headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
        response
    }
}

pub async fn serve(root: &Path, path: PathBuf, method: Method, headers: HeaderMap) -> Response {
    let Ok(file) = tokio::fs::canonicalize(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !file.starts_with(root)
        || !tokio::fs::metadata(&file)
            .await
            .is_ok_and(|metadata| metadata.is_file())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve_file(file, method, headers).await
}

async fn serve_file(file: PathBuf, method: Method, headers: HeaderMap) -> Response {
    let transport_stream = file
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("m2ts"));
    let mut request = Request::new(Body::empty());
    *request.method_mut() = method;
    *request.headers_mut() = headers;
    let mut response = ServeFile::new(file)
        .oneshot(request)
        .await
        .expect("ServeFile is infallible")
        .into_response();
    if transport_stream && response.status().is_success() {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("video/mp2t"),
        );
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-cache"),
    );
    response
}
