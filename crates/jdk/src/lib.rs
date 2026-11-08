#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![deny(clippy::perf)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::implicit_hasher)]
use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs::{self, read},
    path::{Path, PathBuf},
    process::Command,
    str::{Utf8Error, from_utf8},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU32, Ordering},
    },
};

use common::TaskProgress;
use dto::{Class, ClassFolder, SourceDestination};
use loader::{LoaderError, load_class_files};
use my_string::NuVec;
use tokio::task::JoinSet;

#[cfg(not(target_os = "windows"))]
const EXECUTABLE_JAVA: &str = "java";
#[cfg(target_os = "windows")]
const EXECUTABLE_JAVA: &str = "java.exe";

const JDK_CFC: &str = "jdk.cfc";

#[derive(Debug)]
pub enum JdkError {
    Unzip(Option<String>),
    ParserLoader(loader::LoaderError),
    JavaVersionCommand(std::io::Error),
    JimageExtractCommand(std::io::Error),
    JimageGotError(String),
    WorkDir,
    JavaVersionNoLine,
    IO(std::io::Error),
    ZipUtil(zip_util::ZipUtilError),
    JavaNotInPath,
    Utf8(Utf8Error),
    Str,
    Jimage(jimage::types::JimageError),
    NoJimageExecutable,
    Mmemmap,
    Loader(LoaderError),
}

pub async fn load_classes(
    class_map: Arc<RwLock<HashMap<NuVec, Class>>>,
    sender: tokio::sync::watch::Sender<TaskProgress>,
    path: &OsString,
) -> Result<(), JdkError> {
    let (java_path, op_dir) = get_work_dirs(path)?;
    let cache_path = op_dir.join(JDK_CFC);

    if cache_path.exists()
        && let Ok(classes) = loader::load_class_folder(&cache_path)
    {
        if let Ok(mut cm) = class_map.write() {
            cm.reserve(classes.classes.len());
            for class in classes.classes {
                cm.insert(class.class_path.clone(), class);
            }
        }
        return Ok(());
    }
    let class_folder = load_jdk(&java_path, &op_dir, ForceLoader::None, sender).await?;
    if let Err(e) = loader::save_class_folder(cache_path, &class_folder) {
        eprintln!("Failed to save {JDK_CFC} because: {e:?}");
    }
    if let Ok(mut cm) = class_map.write() {
        cm.reserve(class_folder.classes.len());
        for class in class_folder.classes {
            cm.insert(class.class_path.clone(), class);
        }
    }
    Ok(())
}

fn java_executable_location(path: &OsString) -> Option<PathBuf> {
    env::split_paths(path).find_map(|dir| {
        let full_path = dir.join(EXECUTABLE_JAVA);
        if full_path.is_file() {
            Some(full_path)
        } else {
            None
        }
    })
}

#[derive(PartialEq, Eq)]
pub enum ForceLoader {
    None,
    Jmod,
    ModulesOwn,
    ModulesExecutable,
}

impl ForceLoader {
    #[must_use]
    pub const fn is_jmod(&self) -> bool {
        match self {
            Self::None | Self::Jmod => true,
            Self::ModulesOwn | Self::ModulesExecutable => false,
        }
    }
    #[must_use]
    pub const fn is_modules(&self) -> bool {
        match self {
            Self::Jmod => false,
            Self::None | Self::ModulesOwn | Self::ModulesExecutable => true,
        }
    }
}

/// Extracts java jdk from from the java executable in path.
/// returns folder of output
pub async fn load_jdk(
    java_path: &Path,
    op_dir: &Path,
    force_loader: ForceLoader,
    sender: tokio::sync::watch::Sender<TaskProgress>,
) -> Result<ClassFolder, JdkError> {
    extract_source_zip(java_path, op_dir).await?;
    let modules_file = jimage::get_modules_path(java_path);

    if matches!(force_loader, ForceLoader::ModulesOwn) {
        let source_dir = op_dir.join("src");
        let source_dir = source_dir.to_str().ok_or(JdkError::Str)?;
        return load_jimage(&modules_file, &NuVec::new(source_dir.as_bytes()));
    }
    if matches!(force_loader, ForceLoader::ModulesExecutable) {
        let source_dir = op_dir.join("src");
        let source_dir = source_dir.to_str().ok_or(JdkError::Str)?;
        let jimage_executable = get_jimage_executable(java_path);
        return load_modules_with_command(
            jimage_executable,
            modules_file,
            op_dir,
            &NuVec::new(source_dir.as_bytes()),
        );
    }

    if modules_file.exists() && force_loader.is_modules() {
        let source_dir = op_dir.join("src");
        let source_dir = source_dir.to_str().ok_or(JdkError::Str)?;
        let out = load_jimage(&modules_file, &NuVec::new(source_dir.as_bytes()));
        if out.is_ok() {
            return out;
        }
    }

    if force_loader.is_jmod() {
        let jmods_dir = get_jmods_dir(java_path);
        if jmods_dir.exists() {
            let mut jmod_executable = java_path.to_path_buf();
            jmod_executable.push("jmod");
            if cfg!(windows) {
                jmod_executable.set_extension("exe");
            }
            if jmod_executable.exists() {
                return load_jmods(jmods_dir, op_dir, sender).await;
            }
        }
    }
    if modules_file.exists() && force_loader.is_modules() {
        let jimage_executable = get_jimage_executable(java_path);
        let source_dir = op_dir.join("src");
        let source_dir = source_dir.to_str().ok_or(JdkError::Str)?;
        return load_modules_with_command(
            jimage_executable,
            modules_file,
            op_dir,
            &NuVec::new(source_dir.as_bytes()),
        );
    }
    eprintln!("There is no jmod in your jdk: {}", java_path.display());
    load_old(java_path, op_dir).await
}

fn get_jimage_executable(java_path: &Path) -> PathBuf {
    let mut jimage_executable = java_path.to_path_buf();
    jimage_executable.push("jimage");
    if cfg!(windows) {
        jimage_executable.set_extension("exe");
    }
    jimage_executable
}

fn load_modules_with_command(
    jimage_executable: PathBuf,
    modules_file: PathBuf,
    op_dir: &Path,
    source_dir: &NuVec,
) -> Result<ClassFolder, JdkError> {
    if !jimage_executable.exists() {
        return Err(JdkError::NoJimageExecutable);
    }
    let out = op_dir.join("modules");
    if !fs::exists(&out).unwrap_or(false) {
        let _ = fs::create_dir_all(&out);
        let out_param = format!("--dir={}", out.display());
        // jimage extract --dir=/tmp/moduels/ lib/modules
        let output = Command::new(jimage_executable)
            .arg("extract")
            .arg(out_param)
            .arg(modules_file)
            .output()
            .map_err(JdkError::JimageExtractCommand)?;
        if !output.status.success() {
            let err = from_utf8(&output.stderr).map_err(JdkError::Utf8)?;
            return Err(JdkError::JimageGotError(err.to_owned()));
        }
    }

    let classes = load_class_files(&out, 3, true, source_dir).map_err(JdkError::Loader)?;

    Ok(ClassFolder { classes })
}

fn load_jimage(modules_file: &Path, source_dir: &NuVec) -> Result<ClassFolder, JdkError> {
    let buf = read(modules_file).map_err(JdkError::IO)?;
    jimage::parser(&buf, 0, source_dir, true).map_err(JdkError::Jimage)
}

async fn load_old(java_path: &Path, op_dir: &Path) -> Result<ClassFolder, JdkError> {
    let mut java_path = java_path.to_path_buf();
    java_path.pop();
    let jre_lib = java_path.join("jre").join("lib");

    let source_dir = op_dir.join("src");
    let mut rt_jar = jre_lib.join("rt");
    rt_jar.set_extension("jar");
    let mut classes = loader::load_classes_jar(
        &rt_jar,
        SourceDestination::RelativeInFolder(
            source_dir
                .to_str()
                .expect("Should be represented as string")
                .into(),
        ),
    )
    .await
    .map_err(JdkError::ParserLoader)?;

    load_javafx(java_path, op_dir, jre_lib, &mut classes).await?;
    Ok(classes)
}

async fn load_javafx(
    path: PathBuf,
    op_dir: &Path,
    jre_lib: PathBuf,
    classes: &mut ClassFolder,
) -> Result<(), JdkError> {
    let source_dir_jfx = op_dir.join("src_jfx");
    let mut src_zip_jfx = path.join("javafx-src");
    src_zip_jfx.set_extension("zip");
    if src_zip_jfx.exists() {
        unzip_to_dir(&source_dir_jfx, &src_zip_jfx).await?;
        let mut jfxrt = jre_lib.join("ext").join("jfxrt");
        jfxrt.set_extension("jar");
        if jfxrt.exists() {
            let classes_jfx = loader::load_classes_jar(
                jfxrt,
                SourceDestination::RelativeInFolder(
                    source_dir_jfx
                        .to_str()
                        .expect("Should be represented as string")
                        .into(),
                ),
            )
            .await
            .map_err(JdkError::ParserLoader)?;
            classes.append(classes_jfx);
        }
    }
    Ok(())
}

async fn load_jmods(
    jmods: PathBuf,
    op_dir: &Path,
    sender: tokio::sync::watch::Sender<TaskProgress>,
) -> Result<ClassFolder, JdkError> {
    let source_dir = op_dir.join("src");
    let mut handles = JoinSet::<Result<ClassFolder, JdkError>>::new();
    let source_dir = Arc::new(source_dir);
    let completed_number = Arc::new(AtomicU32::new(0));
    let sender = Arc::new(sender);

    match fs::read_dir(&jmods) {
        Err(e) => eprintln!("error reading dir: {:?} {e:?}", jmods.to_str()),
        Ok(jmods) => {
            let mut tasks_number: u32 = 1;
            for jmod in jmods {
                let sender = sender.clone();
                let completed_number = completed_number.clone();
                let source_dir = source_dir.clone();
                if let Ok(jmod) = jmod {
                    if let Ok(ft) = jmod.file_type()
                        && !ft.is_file()
                    {
                        continue;
                    }
                    let jmod = jmod.path();
                    if let Some(jmod_name) = jmod.file_name().and_then(|n| n.to_str()) {
                        let jmod_display = jmod_name.trim_end_matches(".jmod").to_owned();

                        handles.spawn(async move {
                            let relative_source = source_dir.join(&jmod_display);
                            let classes = loader::load_classes_jmod(
                                jmod,
                                SourceDestination::RelativeInFolder(
                                    relative_source
                                        .to_str()
                                        .expect("Should be represented as string")
                                        .into(),
                                ),
                            )
                            .await
                            .map_err(JdkError::ParserLoader);
                            let a = completed_number.fetch_add(1, Ordering::Relaxed);
                            let _ = sender.send(TaskProgress {
                                percentage: (100 * a) / tasks_number,
                                error: false,
                                message: format!("Loaded classes of jmod: {jmod_display}"),
                            });

                            classes
                        });
                    }
                }
                tasks_number += 1;
            }
        }
    }

    let done = handles.join_all().await;
    let mut classes = vec![];

    for r in done {
        match r {
            Ok(c) => classes.extend(c.classes),
            Err(e) => return Err(e),
        }
    }

    Ok(ClassFolder { classes })
}

fn get_jmods_dir(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    path.pop();
    let mut jmods = path.join("jmods");
    if !jmods.exists() {
        let lib_openjdk_jmods = path.join("lib").join("openjdk").join("jmods");
        if lib_openjdk_jmods.exists() {
            jmods = lib_openjdk_jmods;
        }
    }
    jmods
}

pub async fn extract_source_zip(path: &Path, op_dir: &Path) -> Result<(), JdkError> {
    let mut base = path.to_path_buf();
    base.pop();
    let mut src_zip = base.join("lib").join("src");
    src_zip.set_extension("zip");
    // java 8
    if !src_zip.exists() {
        let mut base_src = base.join("src");
        base_src.set_extension("zip");
        if base_src.exists() {
            src_zip = base_src;
        }
    }
    match std::fs::canonicalize(src_zip) {
        Ok(src_zip) => {
            let src_dir = op_dir.join("src");
            unzip_to_dir(&src_dir, &src_zip).await?;
        }
        Err(e) => {
            eprintln!("Unable to extract jdk src.zip, (Broken link?) {e:?}");
        }
    }

    Ok(())
}

async fn unzip_to_dir(dir: &Path, zip: &PathBuf) -> Result<(), JdkError> {
    if !std::fs::exists(zip).unwrap_or(false) {
        return Err(JdkError::Unzip(zip.to_str().map(ToOwned::to_owned)));
    }
    if !dir.exists() {
        zip_util::extract_jar(zip, dir)
            .await
            .map_err(JdkError::ZipUtil)?;
    }
    Ok(())
}

/// Returns java path and opdir
pub fn get_work_dirs(path: &OsString) -> Result<(PathBuf, PathBuf), JdkError> {
    let java_path = java_executable_location(path).ok_or(JdkError::JavaNotInPath)?;
    let mut java_path = std::fs::canonicalize(java_path).map_err(JdkError::IO)?;
    match get_java_version_from_exec(&java_path) {
        Ok(version) => {
            java_path.pop();
            let mut java_folder = java_path.clone();
            java_folder.pop();
            if let Some(java_folder_name) = java_folder.file_name()
                && let Some(java_folder_name) = java_folder_name.to_str()
            {
                if java_folder_name == version || version.starts_with(java_folder_name) {
                    let op_dir = opdir(&version);
                    return Ok((java_path, op_dir));
                }
                let jdk_name = format!("{java_folder_name}{version}");
                let op_dir = opdir(&jdk_name);
                return Ok((java_path, op_dir));
            }
            Err(JdkError::WorkDir)
        }
        Err(e) => {
            java_path.pop();
            let mut java_folder = java_path.clone();
            java_folder.pop();
            if let Some(java_folder_name) = java_folder.file_name()
                && let Some(java_folder_name) = java_folder_name.to_str()
            {
                let op_dir = opdir(java_folder_name);
                return Ok((java_path, op_dir));
            }
            Err(e)
        }
    }
}

fn get_java_version_from_exec(java_path: &PathBuf) -> Result<String, JdkError> {
    let command_output = Command::new(java_path)
        .arg("-version")
        .output()
        .map_err(JdkError::JavaVersionCommand)?;
    let stderr = std::str::from_utf8(&command_output.stderr).map_err(JdkError::Utf8)?;
    let mut lines = stderr.lines();
    let Some(line) = lines.next() else {
        return Err(JdkError::JavaVersionNoLine);
    };
    Ok(line
        .replace(['\"', ' ', '.', '-', '_'], "")
        .replace("version", ""))
}

fn opdir(jdk_name: &str) -> PathBuf {
    let mut op_dir = dirs::cache_dir().expect("There should be a cache dir");
    op_dir = op_dir.join("java");
    op_dir = op_dir.join(jdk_name);
    let _ = fs::create_dir_all(&op_dir);
    op_dir
}

/// This test is public. It can be called with a cli argument
///
/// # Panics
/// When test is not successful.
pub async fn test_load_jdk_modules_executable() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let (java_path, op_dir) = get_work_dirs(&path).unwrap();
    let (sender, _) = tokio::sync::watch::channel::<TaskProgress>(TaskProgress::default());
    let out = load_jdk(&java_path, &op_dir, ForceLoader::ModulesExecutable, sender)
        .await
        .unwrap();

    let string = out.classes.iter().find(|i| i.name == "String");
    assert!(string.is_some());
    assert_eq!(string.unwrap().class_path, "java.lang.String");
    let source = &string.unwrap().get_source().unwrap();
    assert!(source.ends_with(b"src/java.base/java/lang/String.java"));
    assert!(fs::exists(source).unwrap());
}

/// This test is public. It can be called with a cli argument
///
/// # Panics
/// When test is not successful.
pub async fn test_load_jdk_modules_own() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let (java_path, op_dir) = get_work_dirs(&path).unwrap();
    let (sender, _) = tokio::sync::watch::channel::<TaskProgress>(TaskProgress::default());
    let out = load_jdk(&java_path, &op_dir, ForceLoader::ModulesOwn, sender)
        .await
        .unwrap();

    let string = out.classes.iter().find(|i| i.name == "String");
    assert!(string.is_some());
    assert_eq!(string.unwrap().class_path, "java.lang.String");
    let source = &string.unwrap().get_source().unwrap();
    assert!(
        source
            .replace_byte(b'\\', b'/')
            .ends_with(b"src/java.base/java/lang/String.java")
    );
    assert!(fs::exists(source).unwrap());
}

/// This test is public. It can be called with a cli argument
///
/// # Panics
/// When test is not successful.
pub async fn test_load_jdk_jmod() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let (java_path, op_dir) = get_work_dirs(&path).unwrap();
    let (sender, _) = tokio::sync::watch::channel::<TaskProgress>(TaskProgress::default());
    let out = load_jdk(&java_path, &op_dir, ForceLoader::Jmod, sender)
        .await
        .unwrap();

    let string = out.classes.iter().find(|i| i.name == "String");
    assert!(string.is_some());
    assert_eq!(string.unwrap().class_path, "java.lang.String");
    let source = &string.unwrap().get_source().unwrap();
    assert!(
        source
            .replace_byte(b'\\', b'/')
            .ends_with(b"src/java.base/java/lang/String.java")
    );
    assert!(fs::exists(source).unwrap());
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn load_jdk_modules_executable_integration() {
        test_load_jdk_modules_executable().await;
    }

    #[tokio::test]
    async fn load_jdk_modules_own_integration() {
        test_load_jdk_modules_own().await;
    }

    #[tokio::test]
    async fn load_jdk_jmod_integration() {
        test_load_jdk_jmod().await;
    }
}
