use std::time::Duration;

#[cfg(windows)]
pub mod folders;
pub mod transfer;

pub fn normalize(value: &str) -> Result<String, String> {
    let value = value.trim();
    let error = "请输入完整地址，例如 https://example.com";
    let url = reqwest::Url::parse(value).map_err(|_| error)?;
    if !matches!(url.scheme(), "https" | "http")
        || !value.contains("://")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(error.into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub async fn test_server(value: String) -> Result<(), String> {
    let base = normalize(&value)?;
    let error = "连接失败，请检查服务器地址和网络";
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| error)?
        .get(format!("{base}/api/config"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| error)?;
    let mut data = Vec::new();
    while let Some(buf) = response.chunk().await.map_err(|_| error)? {
        if data.len() + buf.len() > 65536 {
            return Err("服务器响应异常".into());
        }
        data.extend_from_slice(&buf);
    }
    let error = "未识别到文件快传服务，请检查地址";
    let config: serde_json::Value = serde_json::from_slice(&data).map_err(|_| error)?;
    if !config["max_files"].is_number() || !config["max_file_size"].is_number() {
        return Err(error.into());
    }
    Ok(())
}
