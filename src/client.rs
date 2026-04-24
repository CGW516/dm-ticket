use std::{env, time::Duration, time::Instant};

use anyhow::Result;
use backoff::future::retry;
use backoff::ExponentialBackoff;
use log::{debug, error, warn};
use reqwest::{
    header::{HeaderMap, HeaderValue},
    Client,
};
use serde_json::{json, Value};
use thiserror::Error;

use crate::models::{ticket::TicketInfoParams, DmRes, DmToken};

const API_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RETRIES: usize = 3;

#[derive(Error, Debug)]
pub enum ApiError {
    #[error("请求错误: {0}")]
    RequestError(#[from] reqwest::Error),
    
    #[error("API返回错误: {0:?}")]
    ApiError(Vec<String>),
    
    #[error("解析错误: {0}")]
    ParseError(#[from] serde_json::Error),
    
    #[error("操作超时")]
    Timeout,
}

const SUCCESS_CODE: u64 = 200;
const SYSTEM_ERROR_CODE: u16 = 500;

pub struct TokenClient {
    pub client: Client,
}

impl TokenClient {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(API_TIMEOUT)
            .connect_timeout(API_TIMEOUT)
            .build()?;
        Ok(Self { client })
    }

    async fn get_value_with_retry(&self, key: &str) -> Result<String> {
        let backoff = ExponentialBackoff {
            max_elapsed_time: Some(Duration::from_secs(60)),
            ..Default::default()
        };

        retry(backoff, || async {
            match self.get_value_internal(key).await {
                Ok(value) => Ok(value),
                Err(e) => {
                    if e.is_timeout() || e.is_connect() {
                        warn!("Token请求错误，准备重试: {}", e);
                        Err(backoff::Error::transient(e))
                    } else {
                        Err(backoff::Error::permanent(e))
                    }
                }
            }
        })
        .await
        .map_err(|e| anyhow::anyhow!("获取token失败: {}", e))
    }

    async fn get_value_internal(&self, key: &str) -> Result<String, reqwest::Error> {
        let url = env::var("TOKEN_SERVER_URL").unwrap();

        let params = json!({
            "key": key,
        });

        let response = self
            .client
            .get(&url)
            .query(&params)
            .timeout(API_TIMEOUT)
            .send()
            .await?;

        let data: Value = response.json().await?;

        let code = data
            .get("code")
            .unwrap_or(&SYSTEM_ERROR_CODE.into())
            .as_u64()
            .unwrap();

        Ok(match code {
            SUCCESS_CODE => {
                let value = data["data"]["value"].as_str().unwrap_or("").to_string();
                debug!("Get {}:{}", key, value);
                value
            }
            _ => {
                warn!("Fail to get {}.", key);
                "".to_string()
            }
        })
    }

    pub async fn get_value(&self, key: &str) -> Result<String> {
        self.get_value_with_retry(key).await
    }

    pub async fn get_bx_ua(&self) -> Result<String> {
        let start = Instant::now();
        let bx_ua = self.get_value("bx_ua").await?;
        debug!("获取bx_ua: {:?}, 花费时间:{:?}", bx_ua, start.elapsed());
        Ok(bx_ua)
    }

    pub async fn get_bx_token(&self) -> Result<String> {
        let start = Instant::now();
        let bx_token = self.get_value("bx_token").await?;
        debug!(
            "获取bx_token: {:?}, 花费时间:{:?}",
            bx_token,
            start.elapsed()
        );
        Ok(bx_token)
    }
}

pub struct DmClient {
    pub client: Client,
    pub token_client: TokenClient,
    pub token: DmToken,
    pub bx_token: String,
}

pub async fn get_token(cookie: &str) -> Result<DmToken> {
    let backoff = ExponentialBackoff {
        max_elapsed_time: Some(Duration::from_secs(60)),
        ..Default::default()
    };

    retry(backoff, || async {
        match get_token_internal(cookie).await {
            Ok(token) => Ok(token),
            Err(e) => {
                error!("获取Token失败，准备重试: {}", e);
                Err(backoff::Error::transient(e))
            }
        }
    })
    .await
    .map_err(|e| anyhow::anyhow!("获取Token最终失败: {}", e))
}

async fn get_token_internal(cookie: &str) -> Result<DmToken> {
    let mut headers = HeaderMap::new();
    let url = "https://mtop.damai.cn/";

    headers.append("origin", HeaderValue::from_str(url)?);
    headers.append("referer", HeaderValue::from_str(url)?);
    headers.append("cookie", HeaderValue::from_str(cookie)?);
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .cookie_store(true)
        .http2_prior_knowledge()
        .timeout(API_TIMEOUT)
        .connect_timeout(API_TIMEOUT)
        .build()?;

    let mut token = DmToken {
        enc_token: "".to_string(),
        token_with_time: "".to_string(),
        token: "".to_string(),
    };

    let url = "https://mtop.damai.cn/h5/mtop.damai.wireless.search.broadcast.list/1.0/?";
    let params = TicketInfoParams::build()?;
    let response = client.get(url).form(&params).timeout(API_TIMEOUT).send().await?;

    for cookie in response.cookies() {
        if cookie.name() == "_m_h5_tk" {
            token.token_with_time = cookie.value().to_string();
            token.token = token.token_with_time.split('_').collect::<Vec<_>>()[0].to_string();
        }
        if cookie.name() == "_m_h5_tk_enc" {
            token.enc_token = cookie.value().to_string();
        }
    }
    Ok(token)
}

impl DmClient {
    pub async fn new(cookie: String) -> Result<Self> {
        let token_client = TokenClient::new()?;

        let bx_token = token_client.get_bx_token().await?;

        let token = get_token(&cookie).await?;

        let mut headers = HeaderMap::new();

        let base_url = "https://mtop.damai.cn/";
        headers.append("origin", HeaderValue::from_str(base_url)?);
        headers.append("referer", HeaderValue::from_str(base_url)?);

        headers.append(
            "cookie",
            HeaderValue::from_str(
                format!(
                    "{};_m_h5_tk_enc={};_m_h5_tk={};",
                    &cookie, token.enc_token, token.token_with_time
                )
                .as_str(),
            )?,
        );
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .cookie_store(true)
            .http2_prior_knowledge()
            .user_agent("Mozilla/5.0 (iPhone; CPU iPhone OS 13_2_3 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/13.0.3")
            .use_rustls_tls()
            .timeout(API_TIMEOUT)
            .connect_timeout(API_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            token,
            token_client,
            bx_token,
        })
    }

    pub async fn request(&self, url: &str, mut params: Value, data: Value) -> Result<DmRes> {
        let backoff = ExponentialBackoff {
            max_elapsed_time: Some(Duration::from_secs(60)),
            ..Default::default()
        };

        let url = url.to_string();
        
        retry(backoff, || async {
            match self.request_internal(&url, params.clone(), data.clone()).await {
                Ok(res) => Ok(res),
                Err(e) => {
                    error!("API请求失败，准备重试: {}", e);
                    Err(backoff::Error::transient(e))
                }
            }
        })
        .await
        .map_err(|e| anyhow::anyhow!("API请求最终失败: {}", e))
    }

    async fn request_internal(&self, url: &str, mut params: Value, data: Value) -> Result<DmRes> {
        let s = format!(
            "{}&{}&{}&{}",
            self.token.token,
            params["t"].as_str().unwrap(),
            params["appKey"].as_str().unwrap(),
            serde_json::to_string(&data)?,
        );

        let sign = format!("{:?}", md5::compute(s));

        params["sign"] = sign.into();

        params["bx-umidtoken"] = self.bx_token.clone().into();
        params["bx-ua"] = self.token_client.get_bx_ua().await?.into();

        let form = json!({
            "data": serde_json::to_string(&data)?,
        });

        let response = self
            .client
            .post(url)
            .query(&params)
            .form(&form)
            .timeout(API_TIMEOUT)
            .send()
            .await?;

        let response_data = response.json::<DmRes>().await?;

        Ok(response_data)
    }
}
