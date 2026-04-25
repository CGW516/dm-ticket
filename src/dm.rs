use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

use crate::{
    client::DmClient,
    config::Account,
    models::{
        order::{OrderForm, OrderInfo, OrderParams, SubmitOrderParams},
        perform::{PerformForm, PerformInfo, PerformParams},
        ticket::{TicketInfo, TicketInfoForm, TicketInfoParams},
        DmRes,
    },
};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Local};
use log::{debug, error, info, warn};
use serde_json::json;
use thiserror::Error;
use tokio::signal;

const SUCCESS_FLAG: &str = "SUCCESS::调用成功";

const SOLD_OUT_PATTERNS: &[&str] = &[
    "库存不足",
    "暂无库存",
    "票已售罄",
    "无票",
    "缺货",
    "暂时缺货",
    "库存为空",
    "无法购买",
    "该场次暂无",
    "本档期无票",
    "不满足购买条件",
];

#[derive(Debug, Clone, PartialEq)]
pub enum BuyAttemptResult {
    Success,
    SoldOut,
    TemporaryError,
}

fn is_sold_out_error(ret: &[String]) -> bool {
    for msg in ret {
        for pattern in SOLD_OUT_PATTERNS {
            if msg.contains(pattern) {
                return true;
            }
        }
    }
    false
}

fn classify_error(ret: &[String]) -> BuyAttemptResult {
    if is_sold_out_error(ret) {
        BuyAttemptResult::SoldOut
    } else {
        BuyAttemptResult::TemporaryError
    }
}

#[derive(Error, Debug)]
pub enum RuntimeError {
    #[error("场次索引 {0} 超出范围，该项目只有 {1} 个场次")]
    SessionIndexOutOfRange(usize, usize),
    
    #[error("票档索引 {0} 超出范围，该场次只有 {1} 个票档")]
    GradeIndexOutOfRange(usize, usize),
    
    #[error("API调用失败: {0}")]
    ApiCallFailed(String),
    
    #[error("初始化失败: {0}")]
    InitializationFailed(String),
    
    #[error("生成订单失败: {0:?}")]
    BuildOrderFailed(Vec<String>),
    
    #[error("提交订单失败: {0:?}")]
    SubmitOrderFailed(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct BuildOrderError {
    pub ret: Vec<String>,
}

impl std::fmt::Display for BuildOrderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.ret)
    }
}

impl std::error::Error for BuildOrderError {}

pub struct DmTicket {
    pub client: DmClient,
    pub account: Account,
}

impl DmTicket {
    pub async fn new(account: Account) -> Result<Self> {
        let cookie = account
            .cookie
            .clone()
            .replace(' ', "")
            .split(';')
            .filter(|e| !e.starts_with("_m_h5_tk"))
            .collect::<Vec<&str>>()
            .join(";");

        let client = DmClient::new(cookie).await?;

        Ok(Self { client, account })
    }

    // 获取门票信息
    pub async fn get_ticket_info(&self, ticket_id: String) -> Result<TicketInfo> {
        let url = "https://mtop.damai.cn/h5/mtop.alibaba.damai.detail.getdetail/1.2";

        let params = TicketInfoParams::build()?;

        let data = TicketInfoForm::build(ticket_id)?;

        let res = self.client.request(url, params, data).await?;

        match res.ret.contains(&SUCCESS_FLAG.to_string()) {
            true => {
                debug!("获取门票信息成功, {:?}", res);

                let ticket_info: TicketInfo =
                    serde_json::from_str(res.data["result"].clone().as_str().unwrap())?;
                Ok(ticket_info)
            }
            false => {
                error!("获取门票信息失败, 结果:{:?}", res.ret);
                Err(anyhow!("获取门票信息失败..."))
            }
        }
    }

    pub async fn build_order_with_ret(
        &self,
        item_id: &String,
        sku_id: &String,
    ) -> Result<(OrderInfo, Vec<String>)> {
        let start = Instant::now();

        let url = "https://mtop.damai.cn/h5/mtop.trade.order.build.h5/4.0/?";

        let params = OrderParams::build()?;

        let data = OrderForm::build(item_id, sku_id, self.account.ticket.num)?;

        let res = self.client.request(url, params, data).await?;

        debug!("生成订单结果:{:?}, 花费时间:{:?}", res, start.elapsed());

        match res.ret.contains(&SUCCESS_FLAG.to_string()) {
            true => {
                let order_info: OrderInfo = serde_json::from_value(res.data)?;
                Ok((order_info, res.ret))
            }
            false => Err(BuildOrderError { ret: res.ret }.into()),
        }
    }

    // 生成订单（保留原有API兼容性）
    pub async fn build_order(&self, item_id: &String, sku_id: &String) -> Result<OrderInfo> {
        self.build_order_with_ret(item_id, sku_id)
            .await
            .map(|(order_info, _)| order_info)
    }

    // 提交订单
    pub async fn submit_order(&self, order_info: OrderInfo) -> Result<DmRes> {
        let start = Instant::now();

        let url = "https://mtop.damai.cn/h5/mtop.trade.order.create.h5/4.0/";

        // 添加提交订单需要的数据
        let mut order_data = json!({});

        for key in order_info.linkage.input.iter() {
            if key.starts_with("dmViewer_") {
                let mut item = order_info.data[key].clone();
                let mut num = self.account.ticket.num;

                let viewer_list = item["fields"]["viewerList"].clone();

                // 需选择实名观演人
                if viewer_list.is_array() && !viewer_list.as_array().unwrap().is_empty() {
                    // 实名观演人比购票数量少
                    if viewer_list.as_array().unwrap().len() < num {
                        warn!("实名观演人小于实际购票数量, 请先添加实名观演人!");
                        num = viewer_list.as_array().unwrap().len();
                    }
                    for i in 0..num {
                        item["fields"]["viewerList"][i]["isUsed"] = true.into();
                    }
                }
                order_data[key] = item;
            } else {
                order_data[key] = order_info.data[key].clone();
            }
        }

        // 添加confirmOrder_1
        let confirm_order_key = &order_info.hierarchy.root;
        order_data[confirm_order_key] = order_info.data[confirm_order_key].clone();

        // 添加order_xxxxx
        let keys_list = order_info.hierarchy.structure[confirm_order_key].clone();
        for k in keys_list.as_array().unwrap() {
            let s = k.as_str().unwrap();
            if s.starts_with("order_") {
                order_data[s] = order_info.data[s].clone();
            }
        }

        let order_hierarchy = json!({
            "structure": order_info.hierarchy.structure
        });

        let order_linkage = json!({
            "common": {
                "compress": order_info.linkage.common.compress,
                "submitParams": order_info.linkage.common.submit_params,
                "validateParams": order_info.linkage.common.validate_params,
            },
            "signature": order_info.linkage.signature,
        });

        let submit_order_params = SubmitOrderParams::build(order_info.global.secret_value)?;

        let feature = json!({
            "subChannel": "damai@damaih5_h5",
            "returnUrl": "https://m.damai.cn/damai/pay-success/index.html?spm=a2o71.orderconfirm.bottom.dconfirm&sqm=dianying.h5.unknown.value",
            "serviceVersion": "2.0.0",
            "dataTags": "sqm:dianying.h5.unknown.value"
        });
        let params = json!({
            "data": serde_json::to_string(&order_data)?,
            "hierarchy": serde_json::to_string(&order_hierarchy)?,
            "linkage": serde_json::to_string(&order_linkage)?,
        });
        let sumbit_order_data = json!({
            "params": serde_json::to_string(&params)?,
            "feature": serde_json::to_string(&feature)?,
        });

        let res = self
            .client
            .request(url, submit_order_params, sumbit_order_data)
            .await?;

        debug!("提交订单结果:{:?}, 花费时间:{:?}", res, start.elapsed());
        Ok(res)
    }

    pub async fn get_perform_info(
        &self,
        ticket_id: String,
        perform_id: String,
    ) -> Result<PerformInfo> {
        let start = Instant::now();

        let url = "https://mtop.damai.cn/h5/mtop.alibaba.detail.subpage.getdetail/2.0/";

        let params = PerformParams::build()?;

        let data = PerformForm::build(ticket_id, perform_id)?;

        let res = self.client.request(url, params, data).await?;

        debug!("获取演出票档信息:{:?}, 花费时间:{:?}", res, start.elapsed());

        let perform_info: PerformInfo = serde_json::from_str(res.data["result"].as_str().unwrap())?;

        Ok(perform_info)
    }

    pub async fn buy(&self, item_id: &String, sku_id: &String) -> Result<bool> {
        let start = Instant::now();

        let order_info = match self.build_order(item_id, sku_id).await {
            Ok(data) => {
                info!("成功生成订单...");
                data
            }
            Err(e) => {
                info!("生成订单失败, {}", e);
                return Ok(false);
            }
        };

        let res = self.submit_order(order_info).await?;

        match res.ret.contains(&SUCCESS_FLAG.to_string()) {
            true => {
                info!(
                    "提交订单成功, 请尽快前往手机APP付款,  此次抢购花费时间:{:?}",
                    start.elapsed()
                );
                Ok(true)
            }
            false => {
                info!(
                    "提交订单失败, 原因:{}, 此次抢购花费时间:{:?}",
                    res.ret[0],
                    start.elapsed()
                );
                Ok(false)
            }
        }
    }

    async fn try_buy_single_attempt(
        &self,
        item_id: &String,
        sku_id: &String,
    ) -> BuyAttemptResult {
        let start = Instant::now();

        let order_info = match self.build_order_with_ret(item_id, sku_id).await {
            Ok((data, _)) => {
                debug!("成功生成订单...");
                data
            }
            Err(e) => {
                if let Some(build_err) = e.downcast_ref::<BuildOrderError>() {
                    return classify_error(&build_err.ret);
                }
                return BuyAttemptResult::TemporaryError;
            }
        };

        let res = match self.submit_order(order_info).await {
            Ok(r) => r,
            Err(_) => return BuyAttemptResult::TemporaryError,
        };

        match res.ret.contains(&SUCCESS_FLAG.to_string()) {
            true => {
                info!(
                    "提交订单成功, 请尽快前往手机APP付款,  此次抢购花费时间:{:?}",
                    start.elapsed()
                );
                BuyAttemptResult::Success
            }
            false => {
                debug!(
                    "提交订单失败, 原因:{}, 此次抢购花费时间:{:?}",
                    res.ret[0],
                    start.elapsed()
                );
                classify_error(&res.ret)
            }
        }
    }

    pub async fn try_buy_session(
        &self,
        item_id: &String,
        sku_id: &String,
        sku_name: &str,
        max_attempts: usize,
    ) -> BuyAttemptResult {
        for attempt in 0..max_attempts {
            info!("[{}] 第{}次尝试抢购...", self.account.remark, attempt + 1);
            
            let result = self.try_buy_single_attempt(item_id, sku_id).await;
            
            match result {
                BuyAttemptResult::Success => {
                    return BuyAttemptResult::Success;
                }
                BuyAttemptResult::SoldOut => {
                    info!("[{}] 检测到票档 {} 已售罄", self.account.remark, sku_name);
                    return BuyAttemptResult::SoldOut;
                }
                BuyAttemptResult::TemporaryError => {
                    if attempt < max_attempts - 1 {
                        debug!("[{}] 第{}次尝试失败，准备重试...", self.account.remark, attempt + 1);
                    }
                }
            }
        }
        
        info!("[{}] 本场次内 {} 次尝试均失败", self.account.remark, max_attempts);
        BuyAttemptResult::TemporaryError
    }

    pub fn ms_to_hms(&self, ms: i64) -> (u64, u64, f64) {
        let sec = ms as f64 / 1000.0;
        let hour = (sec / 3600.0) as u64;
        let rem = sec % 3600.0;
        let min = (rem / 60.0) as u64;
        let sec = rem % 60.0;
        (hour, min, sec)
    }

    pub async fn run(&self) -> Result<()> {
        let ticket_id = self.account.ticket.id.clone();
        let grade_idx = self.account.ticket.grade - 1;
        let session_priorities = self.account.ticket.get_sessions();

        if session_priorities.is_empty() {
            return Err(anyhow!("[{}] 场次优先级列表为空，请检查配置", self.account.remark));
        }

        info!("[{}] 正在获取演唱会信息...", self.account.remark);
        let ticket_info = self.get_ticket_info(ticket_id.clone()).await
            .with_context(|| format!("[{}] 获取演唱会信息失败", self.account.remark))?;

        let ticket_name = ticket_info
            .detail_view_component_map
            .item
            .static_data
            .item_base
            .item_name
            .clone();

        let perform_bases = &ticket_info
            .detail_view_component_map
            .item
            .item
            .perform_bases;
        
        let total_sessions = perform_bases.len();
        info!("[{}] 该项目共有 {} 个场次", self.account.remark, total_sessions);
        info!("[{}] 配置的场次优先级: {:?}", self.account.remark, session_priorities);

        let start_time_str = ticket_info
            .detail_view_component_map
            .item
            .item
            .sell_start_time_str;
        let start_timestamp = ticket_info
            .detail_view_component_map
            .item
            .item
            .sell_start_timestamp
            .parse::<i64>()?;

        println!(
            "\r\n\t账号备注:{}\n\t门票名称:{}\n\t开抢时间:{}\n\t场次优先级: {:?}\n",
            self.account.remark, ticket_name, start_time_str, session_priorities
        );

        let (s, r) = async_channel::unbounded::<bool>();

        let interval = self.account.interval.unwrap_or(50);
        let earliest_submit_time = self.account.earliest_submit_time.unwrap_or(1);

        loop {
            tokio::select! {
                _ = signal::ctrl_c() => {
                    info!("CTRL-C, 退出程序...");
                    return Ok(());
                }

                _ = tokio::time::sleep(Duration::from_millis(interval)) => {
                    let local: DateTime<Local> = Local::now();
                    let millis = local.timestamp_millis();
                    let time_left_millis = start_timestamp - millis;
                    if time_left_millis <= earliest_submit_time {
                        let _ = s.send(true).await;
                    }else{
                        let (hours, minutes, seconds) = self.ms_to_hms(time_left_millis);
                        print!("\r\t开抢倒计时:{}小时:{}分钟:{:.3}秒\t", hours, minutes, seconds);
                        let _ =io::stdout().flush();
                    }
                }

                _ = r.recv() => {
                    info!("[{}] 开始按优先级依次尝试各场次...", self.account.remark);
                    
                    for (priority_idx, &session_config) in session_priorities.iter().enumerate() {
                        let session_idx = session_config - 1;
                        
                        if session_idx >= total_sessions {
                            warn!("[{}] 场次序号 {} 超出范围（共{}个场次），跳过该场次", 
                                self.account.remark, session_config, total_sessions);
                            continue;
                        }

                        let perform_id = perform_bases[session_idx]
                            .performs[0]
                            .perform_id
                            .clone();

                        let perform_name = perform_bases[session_idx]
                            .performs[0]
                            .perform_name
                            .clone();

                        if priority_idx == 0 {
                            info!("[{}] ========================================", self.account.remark);
                            info!("[{}] 正在尝试第1优先级场次: {} (场次序号: {})", 
                                self.account.remark, perform_name, session_config);
                            info!("[{}] ========================================", self.account.remark);
                        } else {
                            info!("[{}] ========================================", self.account.remark);
                            info!("[{}] 切换到第{}优先级场次: {} (场次序号: {})", 
                                self.account.remark, priority_idx + 1, perform_name, session_config);
                            info!("[{}] ========================================", self.account.remark);
                        }

                        info!("[{}] 正在获取场次/票档信息...", self.account.remark);
                        let perform_info = match self.get_perform_info(ticket_id.clone(), perform_id.clone()).await {
                            Ok(info) => info,
                            Err(e) => {
                                warn!("[{}] 获取场次信息失败: {}, 尝试下一个场次", self.account.remark, e);
                                continue;
                            }
                        };
                        
                        let sku_list = &perform_info.perform.sku_list;
                        let total_grades = sku_list.len();
                        info!("[{}] 该场次共有 {} 个票档", self.account.remark, total_grades);
                        
                        if grade_idx >= total_grades {
                            warn!("[{}] 票档序号 {} 超出范围（该场次共{}个票档），尝试下一个场次", 
                                self.account.remark, self.account.ticket.grade, total_grades);
                            continue;
                        }

                        let sku_id = sku_list[grade_idx].sku_id.clone();
                        let sku_name = sku_list[grade_idx].price_name.clone();
                        let item_id = sku_list[grade_idx].item_id.clone();

                        info!("[{}] 当前票档: {} (票档序号: {})", 
                            self.account.remark, sku_name, self.account.ticket.grade);

                        let buy_result = self.try_buy_session(&item_id, &sku_id, &sku_name, 2).await;

                        match buy_result {
                            BuyAttemptResult::Success => {
                                info!("[{}] 抢购成功！场次: {}, 票档: {}", 
                                    self.account.remark, perform_name, sku_name);
                                return Ok(());
                            }
                            BuyAttemptResult::SoldOut => {
                                warn!("[{}] 场次 {} 票档 {} 已售罄，准备切换到下一个场次...", 
                                    self.account.remark, perform_name, sku_name);
                                continue;
                            }
                            BuyAttemptResult::TemporaryError => {
                                warn!("[{}] 场次 {} 抢购遇到临时错误（非售罄），继续尝试下一个场次...", 
                                    self.account.remark, perform_name);
                                continue;
                            }
                        }
                    }
                    
                    error!("[{}] 所有配置的场次都已尝试完毕，均未成功", self.account.remark);
                    return Ok(());
                }
            }
        }
    }
}
