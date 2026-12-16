use crate::metrics::megabytes;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub fn run(package: &Path) -> Result<()> {
    let package = package_mb(package)?;
    println!("安装包 {package:.2} MB");
    Ok(())
}

pub fn package_mb(package: &Path) -> Result<f64> {
    let package = package
        .metadata()
        .with_context(|| format!("读取 {}", package.display()))?;
    ensure!(package.is_file(), "安装包必须是文件");
    ensure!(package.len() > 0, "安装包不能为空");
    Ok(megabytes(package.len()))
}
