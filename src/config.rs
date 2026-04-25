use log::{error, warn};
use schemars::schema::RootSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ConfigError {
    #[error("Cookie不能为空")]
    CookieEmpty,
    
    #[error("门票ID不能为空")]
    TicketIdEmpty,
    
    #[error("购票数量无效: {0}，必须大于0且不超过10")]
    InvalidTicketCount(usize),
    
    #[error("场次索引无效: {0}，必须大于0")]
    InvalidSessionIndex(usize),
    
    #[error("票档索引无效: {0}，必须大于0")]
    InvalidGradeIndex(usize),
    
    #[error("备注不能为空")]
    RemarkEmpty,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum SessionsConfig {
    Single(usize),
    Multiple(Vec<usize>),
}

impl SessionsConfig {
    pub fn into_vec(self) -> Vec<usize> {
        match self {
            SessionsConfig::Single(s) => vec![s],
            SessionsConfig::Multiple(v) => v,
        }
    }
}

impl Default for SessionsConfig {
    fn default() -> Self {
        SessionsConfig::Multiple(Vec::new())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Ticket {
    pub id: String,
    pub num: usize,
    #[serde(default)]
    pub sessions: SessionsConfig,
    pub grade: usize,
}

impl Ticket {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.id.is_empty() {
            return Err(ConfigError::TicketIdEmpty);
        }
        if self.num == 0 || self.num > 10 {
            return Err(ConfigError::InvalidTicketCount(self.num));
        }
        let sessions = match &self.sessions {
            SessionsConfig::Single(s) => vec![*s],
            SessionsConfig::Multiple(v) => v.clone(),
        };
        if sessions.is_empty() {
            return Err(ConfigError::InvalidSessionIndex(0));
        }
        for &session in &sessions {
            if session == 0 {
                return Err(ConfigError::InvalidSessionIndex(session));
            }
        }
        if self.grade == 0 {
            return Err(ConfigError::InvalidGradeIndex(self.grade));
        }
        Ok(())
    }

    pub fn get_sessions(&self) -> Vec<usize> {
        match &self.sessions {
            SessionsConfig::Single(s) => vec![*s],
            SessionsConfig::Multiple(v) => v.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Account {
    pub cookie: String,
    pub remark: String,
    pub ticket: Ticket,
    pub interval: Option<u64>,
    pub earliest_submit_time: Option<i64>,
}

impl Account {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.cookie.is_empty() {
            return Err(ConfigError::CookieEmpty);
        }
        if self.remark.is_empty() {
            warn!("账户备注为空，建议添加备注以便区分不同账户");
        }
        self.ticket.validate()
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Config {
    pub accounts: Vec<Account>,
}

impl Config {
    pub fn validate(&self) -> Result<Vec<(usize, String)>, Vec<(usize, String)>> {
        let mut errors = Vec::new();
        
        if self.accounts.is_empty() {
            errors.push((0, "没有配置任何账户".to_string()));
            return Err(errors);
        }
        
        for (index, account) in self.accounts.iter().enumerate() {
            if let Err(e) = account.validate() {
                errors.push((index + 1, format!("账户{}配置错误: {}", index + 1, e)));
            }
        }
        
        if errors.is_empty() {
            Ok(Vec::new())
        } else {
            Err(errors)
        }
    }
}

fn load_config<T>(path: &str) -> Option<T>
where
    T: DeserializeOwned,
{
    match serde_yaml::from_str::<RootSchema>(
        &std::fs::read_to_string(path).unwrap_or_else(|_| panic!("failure read file {}", path)),
    ) {
        Ok(root_schema) => {
            let data =
                serde_json::to_string_pretty(&root_schema).expect("failure to parse RootSchema");
            let config = serde_json::from_str::<T>(&data)
                .unwrap_or_else(|_| panic!("failure to format json str {}", &data));
            Some(config)
        }
        Err(err) => {
            error!("{}", err);
            None
        }
    }
}

pub fn load_global_config() -> Option<Config> {
    load_config("./config/config.yaml")
}
