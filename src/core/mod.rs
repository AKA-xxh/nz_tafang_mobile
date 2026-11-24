//! 核心业务逻辑
//!
//! 只保留手游端：
//! - `mobile`：进图、切图、商城、视角、波次、放/拆/升级
//! - `character_action`：开局/波前的角色动作（WASD、空格）

pub mod character_action;
pub mod mobile;
