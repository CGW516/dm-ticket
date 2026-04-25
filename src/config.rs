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
pub struct Ticket {
    pub id: String,
    pub num: usize,
    #[serde(default)]
    pub sessions: Vec<usize>,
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
        if self.sessions.is_empty() {
            return Err(ConfigError::InvalidSessionIndex(0));
        }
        for &session in &self.sessions {
            if session == 0 {
                return Err(ConfigError::InvalidSessionIndex(session));
            }
        }
        if self.grade == 0 {
            return Err(ConfigError::InvalidGradeIndex(self.grade));
        }
        Ok(())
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
    // 1.通过std::fs读取配置文件内容
    // 2.通过serde_yaml解析读取到的yaml配置转换成json对象
    match serde_yaml::from_str::<RootSchema>(
        &std::fs::read_to_string(path).unwrap_or_else(|_| panic!("failure read file {}", path)),
    ) {
        Ok(root_schema) => {
            // 通过serde_json把json对象转换指定的model
            let data =
                serde_json::to_string_pretty(&root_schema).expect("failure to parse RootSchema");
            let config = serde_json::from_str::<T>(&data)
                .unwrap_or_else(|_| panic!("failure to format json str {}", &data));
            // 返回格式化结果
            Some(config)
        }
        Err(err) => {
            // 记录日志
            error!("{}", err);
            // 返回None
            None
        }
    }
}

pub fn load_global_config() -> Option<Config> {
    load_config("./config/config.yaml")
}
