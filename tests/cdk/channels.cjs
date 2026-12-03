const assert = require('node:assert/strict');
const { App, Stack } = require('aws-cdk-lib');
const { Template, Match } = require('aws-cdk-lib/assertions');
const { Code, Function, Runtime } = require('aws-cdk-lib/aws-lambda');
const { RunnerChannelWebSocket, SupervisorChannelWebSocket } = require('./lib/index.js');

assert.equal(SupervisorChannelWebSocket, undefined);
const app = new App({ outdir: 'cdk.out' });
const stack = new Stack(app, 'Test');
const handler = new Function(stack, 'Handler', {
  code: Code.fromInline('exports.handler = async () => ({ statusCode: 200 });'),
  handler: 'index.handler',
  runtime: Runtime.NODEJS_22_X,
});
const channel = new RunnerChannelWebSocket(stack, 'Channel', { handler, stageName: 'test' });
assert.ok(channel.url);
assert.ok(channel.managementUrl);
const template = Template.fromStack(stack);
template.hasResourceProperties('AWS::ApiGatewayV2::Api', {
  Name: 'example.channels#RunnerChannel', ProtocolType: 'WEBSOCKET', RouteSelectionExpression: '$request.body.action',
});
template.hasResourceProperties('AWS::ApiGatewayV2::Integration', {
  IntegrationType: 'AWS_PROXY', IntegrationMethod: 'POST', IntegrationUri: Match.anyValue(),
});
template.resourceCountIs('AWS::ApiGatewayV2::Route', 3);
for (const RouteKey of ['$connect', '$disconnect', '$default']) {
  template.hasResourceProperties('AWS::ApiGatewayV2::Route', {
    RouteKey, AuthorizationType: 'NONE', Target: Match.anyValue(),
  });
}
template.hasResourceProperties('AWS::ApiGatewayV2::Stage', { StageName: 'test', AutoDeploy: true });
template.hasResourceProperties('AWS::Lambda::Function', {
  Environment: { Variables: { CRUCIBLE_CHANNEL: 'example.channels#RunnerChannel' } },
});
template.hasResourceProperties('AWS::Lambda::Permission', {
  Action: 'lambda:InvokeFunction', Principal: 'apigateway.amazonaws.com', SourceArn: Match.anyValue(),
});
const [policy] = Object.values(template.findResources('AWS::IAM::Policy'));
const manage = policy.Properties.PolicyDocument.Statement.find(entry => entry.Action === 'execute-api:ManageConnections');
assert.equal(manage.Effect, 'Allow');
assert.match(JSON.stringify(manage.Resource), /test\/POST\/@connections\/\*/);
assert.match(JSON.stringify(manage.Resource), /test\/DELETE\/@connections\/\*/);
