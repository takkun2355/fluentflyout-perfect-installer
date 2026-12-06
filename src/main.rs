
use anyhow::{anyhow, bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use regex::Regex;
use reqwest::blocking::{Client, Response};
use scraper::Html;
use serde_json::Value;
use sha2::{Digest, Sha256};

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use winreg::{
    enums::HKEY_CURRENT_USER,
    RegKey,
};

use zip::ZipArchive;

// ============================================================
// CONFIGURATION
// ============================================================

const GITHUB_API_URL: &str =
    "https://api.github.com/repos/unchihugo/FluentFlyout/releases/latest";

const CHANGELOG_URL: &str =
    "https://fluentflyout.com/changelog/";

const OFFICIAL_DOWNLOAD_URL: &str =
    "https://fluentflyout.com/files/latest/x64";

const MAX_DOWNLOAD_SIZE: u64 =
    2 * 1024 * 1024 * 1024;

const MAX_EXTRACTED_SIZE: u64 =
    4 * 1024 * 1024 * 1024;

const MAX_ARCHIVE_ENTRIES: usize = 20_000;

const BUFFER_SIZE: usize = 65_536;

// ============================================================
// DATA
// ============================================================

struct ReleaseMetadata {
    version: String,
    sha256: String,
}

struct ReleaseInfo {
    version: String,
}

struct TempDirectory {
    path: PathBuf,
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(error) = fs::remove_dir_all(&self.path) {
                eprintln!("[WARN] Cleanup failed: {}", error);
            }
        }
    }
}

// ============================================================
// MAIN
// ============================================================

fn main() {
    println!();
    println!("==========================================");
    println!("       FluentFlyout Auto Installer");
    println!("               YOLO MODE");
    println!("==========================================");
    println!();

    if let Err(error) = run() {
        eprintln!();
        eprintln!("==========================================");
        eprintln!("             INSTALL FAILED");
        eprintln!("==========================================");
        eprintln!("{:#}", error);
        eprintln!();

        let mut input = String::new();
        println!("Press Enter to exit...");
        let _ = std::io::stdin().read_line(&mut input);

        std::process::exit(1);
    }
}

// ============================================================
// WORKFLOW
// ============================================================

fn run() -> Result<()> {
    check_platform()?;

    println!("[1/9] Initializing environment");

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_nanos();

    let work_dir = std::env::temp_dir().join(format!(
        "FluentFlyoutInstaller-{}-{}",
        std::process::id(),
        timestamp
    ));

    fs::create_dir(&work_dir)?;

    let _temp_guard = TempDirectory {
        path: work_dir.clone(),
    };

    let archive_path = work_dir.join("fluentflyout.zip");
    let extract_dir = work_dir.join("extracted");

    fs::create_dir(&extract_dir)?;

    let client = build_client()?;

    // --------------------------------------------------------
    // METADATA
    // --------------------------------------------------------

    println!();
    println!("[2/9] Fetching official release metadata");

    let metadata = fetch_latest_metadata(&client)?;

    println!("[OK] Version: {}", metadata.version);

    // --------------------------------------------------------
    // GITHUB RELEASE
    // --------------------------------------------------------

    println!();
    println!("[3/9] Fetching GitHub release");

    let release = fetch_latest_release(&client)?;

    println!("[GITHUB] Version: {}", release.version);

    if normalize_version(&release.version)
        != normalize_version(&metadata.version)
    {
        bail!(
            "Version mismatch: Changelog={} GitHub={}",
            metadata.version,
            release.version
        );
    }

    // --------------------------------------------------------
    // DOWNLOAD
    // --------------------------------------------------------

    println!();
    println!("[4/9] Downloading FluentFlyout");

    println!(
        "[DOWNLOAD] Official URL: {}",
        OFFICIAL_DOWNLOAD_URL
    );

    let response = client
        .get(OFFICIAL_DOWNLOAD_URL)
        .header(
            reqwest::header::ACCEPT,
            "application/octet-stream, application/zip, */*",
        )
        .send()
        .context("Official download request failed")?
        .error_for_status()
        .context("Official download HTTP error")?;

    println!(
        "[DOWNLOAD] Final URL: {}",
        response.url()
    );

    download_response(response, &archive_path)?;

    println!("[OK] Download completed");

    // --------------------------------------------------------
    // ZIP VALIDATION
    // --------------------------------------------------------

    println!();
    println!("[5/9] Validating ZIP archive");

    verify_zip_signature(&archive_path)?;

    println!("[OK] ZIP signature verified");

    // --------------------------------------------------------
    // SHA256
    // --------------------------------------------------------

    println!();
    println!("[6/9] Verifying SHA256");

    verify_sha256(
        &archive_path,
        &metadata.sha256,
    )?;

    println!("[OK] SHA256 verified");

    // --------------------------------------------------------
    // EXTRACT
    // --------------------------------------------------------

    println!();
    println!("[7/9] Extracting archive");

    extract_archive(
        &archive_path,
        &extract_dir,
    )?;

    println!("[OK] Extraction completed");

    // --------------------------------------------------------
    // FIND INSTALLER
    // --------------------------------------------------------

    println!();
    println!("[8/9] Finding and running official installer");

    let installer_bat = find_file(
        &extract_dir,
        "FluentFlyout_Installer.bat",
    )?
    .ok_or_else(|| anyhow!(
        "FluentFlyout_Installer.bat not found"
    ))?;

    println!(
        "[INSTALLER] {}",
        installer_bat.display()
    );

    run_official_installer(&installer_bat)?;

    println!("[OK] Installer completed");

    // --------------------------------------------------------
    // STARTUP AND LAUNCH
    // --------------------------------------------------------

    println!();
    println!("[9/9] Registering startup");

    let app_id = wait_for_app_id(
        Duration::from_secs(45)
    )?;

    register_startup(&app_id)?;

    println!("[OK] Startup registered");

    println!();
    println!("[LAUNCH] Starting FluentFlyout");

    launch_app(&app_id)?;

    println!();
    println!("==========================================");
    println!("       INSTALLATION COMPLETED");
    println!("==========================================");

    println!("Version: {}", release.version);
    println!("Startup: Enabled");

    Ok(())
}

// ============================================================
// PLATFORM
// ============================================================

fn check_platform() -> Result<()> {
    if !cfg!(windows) {
        bail!("Windows is required");
    }

    if !cfg!(target_arch = "x86_64") {
        bail!("Windows x64 is required");
    }

    Ok(())
}

// ============================================================
// HTTP CLIENT
// ============================================================

fn build_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(30))
        .user_agent("FluentFlyout-Auto-Installer/1.3")
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            // The official download endpoint may redirect to
            // an external HTTPS file host.
            //
            // The final downloaded file is verified against
            // the official SHA256 before extraction.
            if attempt.url().scheme() == "https"
                && attempt.previous().len() < 10
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("Failed to create HTTP client")
}

fn validate_https_url(url: &reqwest::Url) -> Result<()> {
    if url.scheme() != "https" {
        bail!("HTTPS required: {}", url);
    }

    if url.host_str().is_none() {
        bail!("URL host is missing: {}", url);
    }

    Ok(())
}

// ============================================================
// VERSION
// ============================================================

fn normalize_version(version: &str) -> String {
    let mut parts: Vec<&str> = version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .collect();

    while parts.len() > 2
        && parts.last() == Some(&"0")
    {
        parts.pop();
    }

    parts.join(".")
}

// ============================================================
// CHANGELOG
// ============================================================

fn fetch_latest_metadata(
    client: &Client,
) -> Result<ReleaseMetadata> {
    println!("[METADATA] Fetching official changelog...");

    let response = client
        .get(CHANGELOG_URL)
        .send()
        .context("Failed to fetch changelog")?
        .error_for_status()
        .context("Changelog HTTP error")?;

    validate_https_url(response.url())?;

    let html = response.text()?;

    if html.len() > 10 * 1024 * 1024 {
        bail!("Changelog too large");
    }

    let document = Html::parse_document(&html);

    let text = document
        .root_element()
        .text()
        .collect::<Vec<_>>()
        .join(" ");

    let pattern = Regex::new(
        r"(?is)Latest Release.*?Update\s+([0-9]+(?:\.[0-9]+){1,3})\b.*?GitHub Release x64\s+([0-9a-f]{64})"
    )?;

    let captures = pattern
        .captures(&text)
        .ok_or_else(|| anyhow!(
            "Could not parse official release metadata"
        ))?;

    let version = captures
        .get(1)
        .context("Version missing")?
        .as_str()
        .to_string();

    let sha256 = captures
        .get(2)
        .context("SHA256 missing")?
        .as_str()
        .to_lowercase();

    if sha256.len() != 64
        || !sha256.chars().all(|c| c.is_ascii_hexdigit())
    {
        bail!("Invalid SHA256");
    }

    println!("[METADATA] Version: {}", version);
    println!("[METADATA] SHA256: {}", sha256);

    Ok(ReleaseMetadata {
        version,
        sha256,
    })
}

// ============================================================
// GITHUB RELEASE API
// ============================================================

fn fetch_latest_release(
    client: &Client,
) -> Result<ReleaseInfo> {
    println!("[GITHUB] Requesting release API...");

    let response = client
        .get(GITHUB_API_URL)
        .header(
            reqwest::header::ACCEPT,
            "application/vnd.github+json",
        )
        .send()
        .context("GitHub API request failed")?
        .error_for_status()
        .context("GitHub API HTTP error")?;

    validate_https_url(response.url())?;

    if response.url().host_str() != Some("api.github.com") {
        bail!(
            "Unexpected GitHub API response host: {}",
            response.url()
        );
    }

    let data: Value = response
        .json()
        .context("Invalid GitHub API JSON")?;

    let version = data["tag_name"]
        .as_str()
        .context("Release tag missing")?
        .to_string();

    println!(
        "[GITHUB] Latest release tag: {}",
        version
    );

    // GitHub Releases may have an empty assets array.
    // The official FluentFlyout download endpoint is used
    // instead of searching for a release ZIP asset.

    Ok(ReleaseInfo {
        version,
    })
}

// ============================================================
// DOWNLOAD
// ============================================================

fn download_response(
    mut response: Response,
    destination: &Path,
) -> Result<()> {
    println!("[DOWNLOAD] HTTP: {}", response.status());
    println!("[DOWNLOAD] URL: {}", response.url());

    validate_https_url(response.url())?;

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("unknown")
        .to_string();

    println!(
        "[DOWNLOAD] Content-Type: {}",
        content_type
    );

    println!(
        "[DOWNLOAD] Content-Length: {:?}",
        response.headers().get(
            reqwest::header::CONTENT_LENGTH
        )
    );

    if content_type
        .to_ascii_lowercase()
        .contains("text/html")
    {
        bail!(
            "Download returned HTML instead of ZIP. \
             Final URL: {}",
            response.url()
        );
    }

    if !response.status().is_success() {
        bail!("Unexpected HTTP status");
    }

    let total = response
        .content_length()
        .unwrap_or(0);

    if total > MAX_DOWNLOAD_SIZE {
        bail!("Download too large");
    }

    let progress = ProgressBar::new_spinner();

    progress.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} Downloaded {bytes}"
        )?
    );

    let mut file = File::create(destination)?;
    let mut buffer = [0u8; BUFFER_SIZE];
    let mut downloaded = 0u64;

    loop {
        let count = response
            .read(&mut buffer)
            .context("Download stream failed")?;

        if count == 0 {
            break;
        }

        downloaded = downloaded
            .checked_add(count as u64)
            .context("Download size overflow")?;

        if downloaded > MAX_DOWNLOAD_SIZE {
            bail!("Download exceeds size limit");
        }

        file.write_all(&buffer[..count])?;
        progress.inc(count as u64);
    }

    file.flush()?;

    progress.finish_with_message("Download complete");

    println!(
        "[DOWNLOAD] Received: {} bytes",
        downloaded
    );

    if downloaded == 0 {
        bail!("Downloaded file is empty");
    }

    if total > 0 && downloaded != total {
        bail!(
            "Download size mismatch: expected {}, received {}",
            total,
            downloaded
        );
    }

    Ok(())
}

// ============================================================
// ZIP SIGNATURE
// ============================================================

fn verify_zip_signature(path: &Path) -> Result<()> {
    let mut file = File::open(path)?;

    let mut signature = [0u8; 4];

    file.read_exact(&mut signature)
        .context("Downloaded file is too small to be a ZIP archive")?;

    let valid = signature == *b"PK\x03\x04"
        || signature == *b"PK\x05\x06"
        || signature == *b"PK\x07\x08";

    if !valid {
        bail!(
            "Downloaded content is not a ZIP archive. \
             Signature: {:02X?}",
            signature
        );
    }

    Ok(())
}

// ============================================================
// SHA256
// ============================================================

fn verify_sha256(
    path: &Path,
    expected: &str,
) -> Result<()> {
    println!("[VERIFY] Calculating SHA256...");

    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; BUFFER_SIZE];

    loop {
        let count = file.read(&mut buffer)?;

        if count == 0 {
            break;
        }

        hasher.update(&buffer[..count]);
    }

    let actual = hex::encode(hasher.finalize());

    println!("[VERIFY] Expected: {}", expected);
    println!("[VERIFY] Actual:   {}", actual);

    if !actual.eq_ignore_ascii_case(expected) {
        bail!("SHA256 mismatch. Installation cancelled.");
    }

    println!("[VERIFY] SHA256 verified");

    Ok(())
}

// ============================================================
// ZIP EXTRACTION
// ============================================================

fn extract_archive(
    archive_path: &Path,
    destination: &Path,
) -> Result<()> {
    let file = File::open(archive_path)?;

    let mut archive = ZipArchive::new(file)
        .context("Invalid ZIP archive")?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        bail!("Too many archive entries");
    }

    let total = archive.len() as u64;
    let mut extracted_size = 0u64;

    let progress = ProgressBar::new(total);

    progress.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} files"
        )?
        .progress_chars("=>-")
    );

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;

        let relative_path = entry
            .enclosed_name()
            .context("Unsafe ZIP path")?
            .to_path_buf();

        let output_path = destination.join(relative_path);

        if entry.is_dir() {
            fs::create_dir_all(&output_path)?;
            progress.inc(1);
            continue;
        }

        extracted_size = extracted_size
            .checked_add(entry.size())
            .context("Extracted size overflow")?;

        if extracted_size > MAX_EXTRACTED_SIZE {
            bail!("Extracted archive too large");
        }

        let parent = output_path
            .parent()
            .context("Invalid output path")?;

        fs::create_dir_all(parent)?;

        let mut output = File::create(&output_path)?;

        std::io::copy(&mut entry, &mut output)?;

        progress.inc(1);
    }

    progress.finish_with_message("Extraction complete");

    Ok(())
}

// ============================================================
// FIND FILE
// ============================================================

fn find_file(
    root: &Path,
    filename: &str,
) -> Result<Option<PathBuf>> {
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;

            if file_type.is_dir() {
                stack.push(path);
                continue;
            }

            if file_type.is_file()
                && entry.file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(filename)
            {
                return Ok(Some(path));
            }
        }
    }

    Ok(None)
}

// ============================================================
// YOLO INSTALLER
// ============================================================

fn run_official_installer(
    installer_bat: &Path,
) -> Result<()> {
    if !installer_bat.is_file() {
        bail!("Installer BAT does not exist");
    }

    let parent = installer_bat
        .parent()
        .context("Installer directory missing")?;

    println!("[YOLO] Automatic confirmation enabled");

    let mut child = Command::new("cmd.exe")
        .arg("/D")
        .arg("/C")
        .arg("call")
        .arg(installer_bat)
        .current_dir(parent)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context("Could not start official installer")?;

    // Supply a large sequence of Y confirmations.
    // The pipe is closed after writing, so the installer
    // receives EOF once the supplied answers are consumed.

    if let Some(mut stdin) = child.stdin.take() {
        let mut answers = Vec::with_capacity(8192);

        for _ in 0..1024 {
            answers.extend_from_slice(b"Y\r\n");
        }

        stdin.write_all(&answers)
            .context("Failed to send automatic confirmations")?;

        stdin.flush()?;
    }

    let status = child
        .wait()
        .context("Failed waiting for installer")?;

    if !status.success() {
        bail!(
            "Official installer exited with status: {}",
            status
        );
    }

    Ok(())
}

// ============================================================
// APP USER MODEL ID
// ============================================================

fn get_app_user_model_id() -> Result<String> {
    let script = r#"
$ErrorActionPreference = 'Stop'

$pkg = Get-AppxPackage |
    Where-Object { $_.Name -like '*FluentFlyout*' } |
    Sort-Object Version -Descending |
    Select-Object -First 1

if (-not $pkg) {
    exit 2
}

$manifest = Get-AppxPackageManifest -Package $pkg

$app = $manifest.SelectSingleNode(
    "//*[local-name()='Application']"
)

if (-not $app) {
    exit 3
}

[Console]::Write(
    "$($pkg.PackageFamilyName)!$($app.GetAttribute('Id'))"
)
"#;

    let output = Command::new("powershell.exe")
        .arg("-NoLogo")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .output()
        .context("Failed to query FluentFlyout")?;

    if !output.status.success() {
        bail!("FluentFlyout package not found");
    }

    let app_id = String::from_utf8(output.stdout)?
        .trim()
        .to_string();

    if app_id.is_empty()
        || !app_id.contains('!')
        || app_id.contains('\n')
    {
        bail!("Invalid AppUserModelID");
    }

    Ok(app_id)
}

fn wait_for_app_id(
    timeout: Duration,
) -> Result<String> {
    let start = std::time::Instant::now();

    loop {
        match get_app_user_model_id() {
            Ok(app_id) => return Ok(app_id),
            Err(error) => {
                if start.elapsed() >= timeout {
                    return Err(error).context(
                        "FluentFlyout package registration timed out"
                    );
                }

                println!("[WAIT] Waiting for package...");

                std::thread::sleep(
                    Duration::from_secs(2)
                );
            }
        }
    }
}

// ============================================================
// STARTUP
// ============================================================

fn register_startup(app_id: &str) -> Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    let (key, _) = hkcu.create_subkey(
        r"Software\Microsoft\Windows\CurrentVersion\Run"
    )?;

    let command = format!(
        "explorer.exe shell:AppsFolder\\{}",
        app_id
    );

    key.set_value(
        "FluentFlyout",
        &command
    )?;

    println!("[STARTUP] {}", command);

    Ok(())
}

// ============================================================
// LAUNCH
// ============================================================

fn launch_app(app_id: &str) -> Result<()> {
    let target = format!(
        "shell:AppsFolder\\{}",
        app_id
    );

    Command::new("explorer.exe")
        .arg(target)
        .spawn()
        .context("Failed to launch FluentFlyout")?;

    Ok(())
}
