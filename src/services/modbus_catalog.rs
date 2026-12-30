//! 内部寄存器变量表：启动时装入内存，按地址 / 分类 / 搜索选择。
//!
//! 出厂数据在 `assets/modbus_catalog.json`，首次运行写入本机配置目录。
//! 之后只读写这份内部表，不再打开 Excel。用户改过的项以 overrides 覆盖同地址变量。

use std::fs;
use std::path::PathBuf;

use log::{info, warn};
use serde::{Deserialize, Serialize};

use super::ble::modbus::{parse_register_address, parse_value_type, stored_value_type};
use super::config_dir;
use crate::ui::RegValueType;

const CONFIG_VERSION: u32 = 2;
const USER_CATEGORY: &str = "当前配置";
const BUNDLED_CATALOG: &str = include_str!("../../assets/modbus_catalog.json");

/// 一条可添加的寄存器变量。
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogVar {
    pub category: String,
    pub section: String,
    pub start: u16,
    pub count: u16,
    pub var_name: String,
    pub name: String,
    pub value_type: RegValueType,
    pub scale: i32,
    pub unit: String,
    pub notes: String,
    /// 来自当前查询/配置标签的覆盖项，同地址时优先于内部表。
    pub from_user: bool,
}

impl CatalogVar {
    pub fn end(&self) -> u16 {
        self.start.saturating_add(self.count.saturating_sub(1))
    }

    pub fn contains(&self, addr: u16) -> bool {
        addr >= self.start && addr <= self.end()
    }

    pub fn type_label(&self) -> &'static str {
        match self.value_type {
            RegValueType::Float => "浮点",
            RegValueType::Text => "字符串",
            RegValueType::Integer => "整数",
        }
    }

    pub fn match_label(&self) -> String {
        let span = if self.count > 1 {
            format!("{}–{} ×{}", self.start, self.end(), self.count)
        } else {
            self.start.to_string()
        };
        let title = if self.name.is_empty() {
            self.var_name.as_str()
        } else {
            self.name.as_str()
        };
        let extra = if !self.var_name.is_empty() && self.var_name != title {
            format!("  {}", self.var_name)
        } else {
            String::new()
        };
        format!("{span}  {title}{extra}  {}", self.type_label())
    }

    fn search_blob(&self) -> String {
        format!(
            "{} {} {} {} {} {} {}",
            self.start,
            self.end(),
            self.var_name,
            self.name,
            self.category,
            self.section,
            self.notes
        )
        .to_lowercase()
    }
}

/// 用户改过的选项，落盘后覆盖内部表同地址变量。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogOverride {
    pub start: u16,
    pub count: u16,
    pub name: String,
    pub value_type: String,
    pub scale: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedVar {
    category: String,
    section: String,
    start: u16,
    count: u16,
    var_name: String,
    name: String,
    value_type: String,
    scale: i32,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    notes: String,
}

#[derive(Serialize, Deserialize)]
struct SavedCatalog {
    version: u32,
    #[serde(default)]
    vars: Vec<SavedVar>,
    #[serde(default)]
    overrides: Vec<CatalogOverride>,
}

/// UI 线程上的变量表与当前筛选。
pub struct CatalogState {
    pub status: String,
    pub vars: Vec<CatalogVar>,
    pub base_vars: Vec<CatalogVar>,
    pub overrides: Vec<CatalogOverride>,
    pub search: String,
    pub category_index: i32,
    pub section_index: i32,
    pub filtered: Vec<usize>,
}

impl CatalogState {
    pub fn load() -> Self {
        let bundled = parse_catalog_json(BUNDLED_CATALOG).unwrap_or_else(|err| {
            warn!(target: "ble_gui::catalog", "内置变量表无法解析: {err}");
            Vec::new()
        });
        let saved = load_saved();
        let (base_vars, overrides) = match saved {
            Some(cfg) if cfg.version == CONFIG_VERSION && !cfg.vars.is_empty() => {
                (cfg.vars.into_iter().map(saved_to_var).collect(), cfg.overrides)
            }
            Some(cfg) => (bundled, cfg.overrides),
            None => (bundled, Vec::new()),
        };
        let mut state = Self {
            status: String::new(),
            vars: Vec::new(),
            base_vars,
            overrides,
            search: String::new(),
            category_index: 0,
            section_index: 0,
            filtered: Vec::new(),
        };
        if state.base_vars.is_empty() {
            state.status = "内部变量表为空".into();
        } else {
            state.status = format!("已加载内部变量表（{} 个变量）", state.base_vars.len());
            info!(
                target: "ble_gui::catalog",
                "内部变量表 {} 个变量",
                state.base_vars.len()
            );
        }
        state.rebuild_vars();
        state.persist();
        state
    }

    pub fn rebuild_vars(&mut self) {
        self.vars = merge_overrides(&self.base_vars, &self.overrides);
        self.refilter();
    }

    /// 用当前标签里的项覆盖内存表，不立刻落盘。
    pub fn seed_from_live(&mut self, items: &[CatalogOverride]) {
        self.vars = merge_overrides(&self.vars, items);
        self.refilter();
    }

    pub fn persist(&self) {
        if let Err(err) = save_saved(&self.base_vars, &self.overrides) {
            warn!(target: "ble_gui::catalog", "保存变量表失败: {err}");
        }
    }

    pub fn categories(&self) -> Vec<String> {
        let mut out = vec!["全部".to_string()];
        for var in &self.vars {
            if !out.iter().any(|c| c == &var.category) {
                out.push(var.category.clone());
            }
        }
        out
    }

    pub fn sections(&self) -> Vec<String> {
        let mut out = vec!["全部".to_string()];
        let category = self.selected_category();
        for var in &self.vars {
            if let Some(cat) = &category {
                if &var.category != cat {
                    continue;
                }
            }
            if var.section.is_empty() {
                continue;
            }
            if !out.iter().any(|s| s == &var.section) {
                out.push(var.section.clone());
            }
        }
        out
    }

    fn selected_category(&self) -> Option<String> {
        let cats = self.categories();
        let idx = self.category_index.max(0) as usize;
        cats.get(idx)
            .filter(|c| c.as_str() != "全部")
            .cloned()
    }

    fn selected_section(&self) -> Option<String> {
        let secs = self.sections();
        let idx = self.section_index.max(0) as usize;
        secs.get(idx)
            .filter(|s| s.as_str() != "全部")
            .cloned()
    }

    pub fn refilter(&mut self) {
        let category = self.selected_category();
        let section = self.selected_section();
        let query = self.search.trim().to_lowercase();
        self.filtered = self
            .vars
            .iter()
            .enumerate()
            .filter(|(_, var)| {
                if let Some(cat) = &category {
                    if &var.category != cat {
                        return false;
                    }
                }
                if let Some(sec) = &section {
                    if &var.section != sec {
                        return false;
                    }
                }
                if query.is_empty() {
                    return true;
                }
                var.search_blob().contains(&query)
                    || query
                        .parse::<u16>()
                        .ok()
                        .is_some_and(|addr| var.contains(addr))
            })
            .map(|(i, _)| i)
            .collect();
    }

    pub fn find_by_address(&self, addr: u16) -> Option<&CatalogVar> {
        self.vars.iter().find(|v| v.contains(addr))
    }

    /// 用当前查询/配置项覆盖同起始地址的变量；没有的补进「当前配置」。
    pub fn import_items(&mut self, items: &[CatalogOverride]) {
        for item in items {
            if let Some(existing) = self.overrides.iter_mut().find(|o| o.start == item.start) {
                *existing = item.clone();
            } else {
                self.overrides.push(item.clone());
            }
        }
        self.rebuild_vars();
        self.persist();
    }

    /// 用户改过表单后，把这条记下来，下次同地址仍用改过的值。
    pub fn remember_edit(&mut self, item: CatalogOverride) {
        if let Some(existing) = self.overrides.iter_mut().find(|o| o.start == item.start) {
            *existing = item;
        } else {
            self.overrides.push(item);
        }
        self.rebuild_vars();
        self.persist();
    }
}

pub fn override_from_form(
    name: &str,
    register: &str,
    value_type: RegValueType,
    count: i32,
    scale: i32,
) -> Option<CatalogOverride> {
    let start = parse_register_address(register).ok()?;
    Some(CatalogOverride {
        start,
        count: count.clamp(1, 125) as u16,
        name: name.trim().to_string(),
        value_type: stored_value_type(value_type).to_string(),
        scale: scale.max(1),
    })
}

fn parse_catalog_json(text: &str) -> Result<Vec<CatalogVar>, String> {
    let rows: Vec<SavedVar> =
        serde_json::from_str(text).map_err(|e| format!("变量表 JSON 无法解析：{e}"))?;
    if rows.is_empty() {
        return Err("变量表是空的".into());
    }
    Ok(rows.into_iter().map(saved_to_var).collect())
}

fn saved_to_var(row: SavedVar) -> CatalogVar {
    CatalogVar {
        category: row.category,
        section: row.section,
        start: row.start,
        count: row.count.max(1),
        var_name: row.var_name,
        name: row.name,
        value_type: parse_value_type(&row.value_type),
        scale: row.scale.max(1),
        unit: row.unit,
        notes: row.notes,
        from_user: false,
    }
}

fn var_to_saved(var: &CatalogVar) -> SavedVar {
    SavedVar {
        category: var.category.clone(),
        section: var.section.clone(),
        start: var.start,
        count: var.count,
        var_name: var.var_name.clone(),
        name: var.name.clone(),
        value_type: stored_value_type(var.value_type).to_string(),
        scale: var.scale,
        unit: var.unit.clone(),
        notes: var.notes.clone(),
    }
}

fn merge_overrides(base: &[CatalogVar], overrides: &[CatalogOverride]) -> Vec<CatalogVar> {
    let mut vars = base.to_vec();
    for item in overrides {
        if item.name.trim().is_empty() {
            continue;
        }
        if let Some(existing) = vars.iter_mut().find(|v| v.start == item.start) {
            existing.name = item.name.clone();
            existing.count = item.count.max(1);
            existing.value_type = parse_value_type(&item.value_type);
            existing.scale = if item.scale > 0 {
                item.scale
            } else {
                existing.scale.max(1)
            };
            existing.from_user = true;
        } else {
            vars.push(CatalogVar {
                category: USER_CATEGORY.to_string(),
                section: String::new(),
                start: item.start,
                count: item.count.max(1),
                var_name: String::new(),
                name: item.name.clone(),
                value_type: parse_value_type(&item.value_type),
                scale: item.scale.max(1),
                unit: String::new(),
                notes: String::new(),
                from_user: true,
            });
        }
    }
    vars.sort_by_key(|v| v.start);
    vars
}

fn saved_path() -> Option<PathBuf> {
    config_dir::config_file("modbus_catalog.toml")
}

fn load_saved() -> Option<SavedCatalog> {
    let path = saved_path()?;
    let text = fs::read_to_string(path).ok()?;
    toml::from_str(&text).ok()
}

fn save_saved(vars: &[CatalogVar], overrides: &[CatalogOverride]) -> Result<(), String> {
    let Some(path) = saved_path() else {
        return Err("无法定位配置目录".into());
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let cfg = SavedCatalog {
        version: CONFIG_VERSION,
        vars: vars.iter().map(var_to_saved).collect(),
        overrides: overrides.to_vec(),
    };
    let text = toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    fs::write(path, text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_has_known_variables() {
        let vars = parse_catalog_json(BUNDLED_CATALOG).expect("bundled catalog");
        assert!(vars.len() > 1000);
        let inv = vars.iter().find(|v| v.start == 1101).expect("InvType");
        assert_eq!(inv.count, 6);
        assert_eq!(inv.value_type, RegValueType::Text);
        let sn = vars.iter().find(|v| v.start == 1107).expect("InvSN");
        assert_eq!(sn.count, 4);
        let model = vars.iter().find(|v| v.start == 11000).expect("iot model");
        assert_eq!(model.count, 6);
        let power = vars.iter().find(|v| v.start == 140).expect("DC power");
        assert_eq!(power.count, 2);
        assert!(power.contains(141));
        let volt = vars.iter().find(|v| v.start == 100).expect("TotalVoltage");
        assert_eq!(volt.scale, 10);
        let inner = vars.iter().find(|v| v.contains(1103)).expect("snap 1103");
        assert_eq!(inner.start, 1101);
    }

    #[test]
    fn user_override_wins_on_same_start() {
        let excel = vec![CatalogVar {
            category: "逆变定义0-5999".into(),
            section: String::new(),
            start: 1101,
            count: 6,
            var_name: "InvType".into(),
            name: "逆变器的机型".into(),
            value_type: RegValueType::Text,
            scale: 1,
            unit: String::new(),
            notes: String::new(),
            from_user: false,
        }];
        let merged = merge_overrides(
            &excel,
            &[CatalogOverride {
                start: 1101,
                count: 6,
                name: "InvType".into(),
                value_type: "string".into(),
                scale: 1,
            }],
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name, "InvType");
        assert!(merged[0].from_user);
    }
}
