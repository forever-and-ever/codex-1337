use crate::config::Config;

pub(super) fn retain_checked_tool_gates(config: &mut Config, current: &Config) {
    if config.tool_gates != current.tool_gates {
        // Retaining only the projection would let the next user refresh load
        // the rejected managed gates. Keep the checked layers and new restrictions.
        config.config_layer_stack = current
            .config_layer_stack
            .with_mcp_requirements_from(&config.config_layer_stack);
        config.tool_gates.clone_from(&current.tool_gates);
        config.plugins.clone_from(&current.plugins);
    }
}
