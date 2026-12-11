//! Import from other apps

use crate::domain::Program;
use crate::domain::program::WindowBehaviour;

/// An app read from another app
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedProgram {
    pub program: Program,
    pub custom_icon: Option<String>,
}

/// Parse iRacing Manager's settings XML
pub fn parse_iracing_manager(xml: &str) -> Result<Vec<ImportedProgram>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("the file isn't valid XML ({e})"))?;
    let child_text = |node: roxmltree::Node, name: &str| -> Option<String> {
        node.children()
            .find(|c| c.has_tag_name(name))
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
    };
    let flag = |node: roxmltree::Node, name: &str| {
        child_text(node, name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
    };

    let programs = doc
        .descendants()
        .filter(|n| n.has_tag_name("Program") && n.parent().is_some_and(|p| p.has_tag_name("Programs")))
        .filter_map(|node| {
            let file_name = child_text(node, "FileName")?;
            let path = match child_text(node, "InstallLocation") {
                Some(dir) => format!("{}\\{file_name}", dir.trim_end_matches(['\\', '/'])),
                None => file_name.clone(),
            };
            let mut program = Program::from_path(&path);
            if let Some(name) = child_text(node, "DisplayName") {
                program.name = name;
            }
            program.start_with_iracing_sim = flag(node, "StartWithIRacing");
            program.stop_with_iracing_sim = flag(node, "StopWithIRacing");
            if flag(node, "StartHidden") {
                program.set_window_behaviour(WindowBehaviour::StartHidden);
            }
            program.normalize();
            Some(ImportedProgram {
                program,
                custom_icon: child_text(node, "PicturePath"),
            })
        })
        .collect();
    Ok(programs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<Settings>
  <Programs>
    <Program>
      <DisplayName>Crew Chief</DisplayName>
      <FileName>CrewChiefV4.exe</FileName>
      <InstallLocation>C:\Program Files (x86)\Britton IT Ltd\CrewChiefV4\</InstallLocation>
      <StartWithIRacing>true</StartWithIRacing>
      <StopWithIRacing>false</StopWithIRacing>
      <StartHidden>true</StartHidden>
      <PicturePath>C:\icons\cc.png</PicturePath>
    </Program>
    <Program><DisplayName>No file</DisplayName></Program>
  </Programs>
</Settings>"#;

    #[test]
    fn parses_programs() {
        let imported = parse_iracing_manager(XML).unwrap();
        assert_eq!(imported.len(), 1);
        let p = &imported[0].program;
        assert_eq!(p.name, "Crew Chief");
        assert_eq!(
            p.file_path,
            r"C:\Program Files (x86)\Britton IT Ltd\CrewChiefV4\CrewChiefV4.exe"
        );
        assert!(p.start_with_iracing_sim && !p.stop_with_iracing_sim);
        assert_eq!(p.window_behaviour(), WindowBehaviour::StartHidden);
        assert_eq!(imported[0].custom_icon.as_deref(), Some(r"C:\icons\cc.png"));
    }

    #[test]
    fn rejects_invalid_xml() {
        assert!(parse_iracing_manager("<nope").is_err());
    }
}
