//! Bounded extraction of laser facts from FluidNC's generated $CD format.
#[derive(Clone, Debug, Default)]
pub(super) struct LaserConfiguration {
    bytes: usize,
    root: String,
    laser_sections: usize,
    tools: usize,
    tool: Option<u32>,
    speed_map: Option<String>,
    report_inches: Option<bool>,
    automatic_macros: [Option<String>; 5],
}

impl LaserConfiguration {
    pub(super) fn record(&mut self, line: &str) -> Result<(), String> {
        self.bytes = self.bytes.saturating_add(line.len() + 1);
        if self.bytes > 64 * 1024 {
            return Err("FluidNC configuration exceeds the 64 KiB observation limit".into());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let (key, value) = trimmed
            .split_once(':')
            .ok_or("invalid generated FluidNC configuration record")?;
        let value = value.trim();
        let indent = line.len() - line.trim_start_matches(' ').len();
        if line.contains('\t') || !indent.is_multiple_of(2) {
            return Err("invalid generated FluidNC configuration indentation".into());
        }
        if indent == 0 {
            self.root = key.into();
            if key == "Laser" {
                if !value.is_empty() {
                    return Err("invalid FluidNC laser section".into());
                }
                self.laser_sections += 1;
            } else if key == "report_inches" {
                let inches = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err("invalid FluidNC report_inches value".into()),
                };
                if self.report_inches.replace(inches).is_some() {
                    return Err("duplicate FluidNC report_inches".into());
                }
            }
        } else if indent == 2 {
            if self.root == "macros" {
                if let Some(index) = [
                    "startup_line0",
                    "startup_line1",
                    "after_homing",
                    "after_reset",
                    "after_unlock",
                ]
                .iter()
                .position(|name| *name == key)
                {
                    if self.automatic_macros[index].replace(value.into()).is_some() {
                        return Err("duplicate FluidNC automatic macro".into());
                    }
                }
            }
            if key == "tool_num" {
                self.tools += 1;
                if self.root == "Laser" {
                    let tool = value
                        .parse()
                        .map_err(|_| "invalid FluidNC laser tool number")?;
                    if self.tool.replace(tool).is_some() {
                        return Err("multiple FluidNC laser tools".into());
                    }
                }
            }
            if self.root == "Laser"
                && key == "speed_map"
                && self.speed_map.replace(value.into()).is_some()
            {
                return Err("duplicate FluidNC laser speed map".into());
            }
        }
        Ok(())
    }

    pub(super) fn startup_blocks(&self) -> Result<[String; 2], String> {
        Ok([
            self.automatic_macros[0]
                .clone()
                .ok_or("missing FluidNC startup_line0")?,
            self.automatic_macros[1]
                .clone()
                .ok_or("missing FluidNC startup_line1")?,
        ])
    }

    pub(super) fn power_range(
        &self,
        maximum: u32,
        report_inches: bool,
    ) -> Result<[u32; 2], String> {
        if self.laser_sections != 1 || self.tools != 1 || self.tool != Some(0) {
            return Err("FluidNC requires one laser spindle with tool number zero".into());
        }
        if self
            .automatic_macros
            .iter()
            .any(|value| value.as_deref() != Some(""))
        {
            return Err(
                "FluidNC automatic startup/reset/unlock macros must be observed empty".into(),
            );
        }
        if self.report_inches != Some(report_inches) {
            return Err("FluidNC configuration and $13 report different units".into());
        }
        let points = self
            .speed_map
            .as_deref()
            .ok_or("missing FluidNC laser speed map")?
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        let [zero, full] = points.as_slice() else {
            return Err("FluidNC laser requires a two-point linear speed map".into());
        };
        let point = |value: &str| -> Result<(u32, f64), String> {
            let (speed, percent) = value
                .split_once('=')
                .ok_or("invalid FluidNC speed map point")?;
            let speed = speed.parse().map_err(|_| "invalid FluidNC speed value")?;
            let percent = percent
                .strip_suffix('%')
                .ok_or("missing FluidNC speed map percentage")?
                .parse::<f64>()
                .map_err(|_| "invalid FluidNC percentage")?;
            if !percent.is_finite() {
                return Err("nonfinite FluidNC speed map percentage".into());
            }
            Ok((speed, percent))
        };
        if point(zero)? != (0, 0.0) || point(full)? != (maximum, 100.0) || maximum == 0 {
            return Err(
                "FluidNC speed map must span zero to the observed maximum at 100 percent".into(),
            );
        }
        Ok([0, maximum])
    }
}
