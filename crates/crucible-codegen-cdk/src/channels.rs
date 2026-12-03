use std::fmt::Write;

use crucible_ir::ir::{Channel, Service};

pub(crate) fn construct_name(channel: &Channel) -> String {
    format!("{}WebSocket", crate::source::upper_first(channel.id.name()))
}

pub(crate) fn emit(service: &Service) -> String {
    let mut out = include_str!("../runtime/channels.ts").replace("\r\n", "\n");
    for channel in &service.channels {
        let class = construct_name(channel);
        let name = serde_json::to_string(&channel.id.to_string()).unwrap();
        writeln!(
            out,
            "\n/** API Gateway WebSocket deployment for {class}. */
export class {class} extends Construct {{
  /** The complete WebSocket stage URL. */
  public readonly url: string;
  /** The HTTPS endpoint for the API Gateway Management API. */
  public readonly managementUrl: string;

  public constructor(scope: Construct, id: string, props: ChannelProps) {{
    super(scope, id);
    const {{ api, stage }} = deployChannel(this, {name}, props);
    this.url = `${{api.attrApiEndpoint}}/${{stage.ref}}`;
    this.managementUrl = `https://${{api.ref}}.execute-api.${{Stack.of(this).region}}.${{Stack.of(this).urlSuffix}}/${{stage.stageName}}`;
  }}
}}"
        )
        .unwrap();
    }
    out
}
