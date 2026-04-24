use anyhow::Result;
use dm_ticket::{
    config::{load_global_config, Account, Config},
    dm,
};
use futures::future::join_all;
use dotenv::dotenv;
use log::{error, info, warn};
use std::env;

#[tokio::main]
async fn main() -> Result<()> {

    dotenv().ok();

    if env::var("RUST_LOG").is_err() {
        env::set_var("RUST_LOG", "INFO");
    }

    if env::var("TOKEN_SERVER_URL").is_err() {
        env::set_var("TOKEN_SERVER_URL", "http://127.0.0.1:8080/");
    }

    pretty_env_logger::init();

    info!("开始加载配置...");
    let config: Config = load_global_config().expect("加载配置文件失败");

    info!("开始验证配置...");
    match config.validate() {
        Ok(_) => {
            info!("配置验证通过");
        }
        Err(errors) => {
            error!("配置验证失败，发现以下错误:");
            for (index, err) in errors {
                error!("  [账户{}] {}", index, err);
            }
            error!("请修正配置后再启动程序");
            std::process::exit(1);
        }
    }

    let valid_accounts: Vec<Account> = config.accounts
        .into_iter()
        .enumerate()
        .filter_map(|(index, account)| {
            match account.validate() {
                Ok(_) => {
                    info!("账户 [{}] 配置验证通过", account.remark);
                    Some(account)
                }
                Err(e) => {
                    error!("账户 [{}] 配置错误: {}, 跳过该账户", 
                        if account.remark.is_empty() { format!("第{}个", index + 1) } else { account.remark.clone() }, 
                        e
                    );
                    None
                }
            }
        })
        .collect();

    if valid_accounts.is_empty() {
        error!("没有有效的账户配置，程序退出");
        std::process::exit(1);
    }

    info!("共有 {} 个有效账户，开始启动...", valid_accounts.len());

    let mut handlers = Vec::new();

    for account in valid_accounts.into_iter() {
        let remark = account.remark.clone();
        let handler = tokio::spawn(async move {
            info!("[{}] 正在初始化...", remark);
            
            match dm::DmTicket::new(account).await {
                Ok(dm_ticket) => {
                    info!("[{}] 初始化成功", remark);
                    
                    if let Err(e) = dm_ticket.run().await {
                        error!("[{}] 运行时错误: {}", remark, e);
                    }
                }
                Err(e) => {
                    error!("[{}] 初始化失败: {}", remark, e);
                }
            }
            
            warn!("[{}] 账户任务结束", remark);
        });
        handlers.push(handler);
    }

    info!("所有账户已启动，等待执行完成...");
    
    join_all(handlers).await;

    info!("所有账户任务已完成，程序退出");

    Ok(())
}
