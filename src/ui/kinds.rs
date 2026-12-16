//! 配置文件里的整数和界面枚举之间的转换。
//!
//! 页面、阶段、寄存器类型直接用 Slint 生成的枚举。自定义配置项的输入框由解析类型决定。

use crate::ui::{ConfigWidget, RegValueType};

pub fn config_widget_to_stored(kind: ConfigWidget) -> i32 {
    match kind {
        ConfigWidget::Switch => 0,
        ConfigWidget::Text => 1,
        ConfigWidget::Number => 2,
    }
}

/// 自定义配置项的输入框由解析类型决定：字符串用文本框，整数和浮点用数值框。
pub fn config_widget_for_value(kind: RegValueType) -> ConfigWidget {
    match kind {
        RegValueType::Text => ConfigWidget::Text,
        RegValueType::Integer | RegValueType::Float => ConfigWidget::Number,
    }
}
