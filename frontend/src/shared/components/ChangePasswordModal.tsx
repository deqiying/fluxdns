import { useEffect } from "react";
import { useMutation } from "@tanstack/react-query";
import { Alert, App, Button, Form, Input, Modal, Space } from "antd";
import { KeyRound } from "lucide-react";
import { changePassword } from "@/modules/auth/api";
import { getSafeErrorMessage } from "@/shared/api/errors";

interface PasswordFormValues {
  current_password: string;
  new_password: string;
  confirm_password: string;
}

export function ChangePasswordModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { message } = App.useApp();
  const [form] = Form.useForm<PasswordFormValues>();
  const mutation = useMutation({
    mutationFn: (values: PasswordFormValues) =>
      changePassword({ current_password: values.current_password, new_password: values.new_password }),
    onSuccess: () => {
      void message.success("密码已更新，其他端会话已失效");
      onClose();
    },
  });

  useEffect(() => {
    if (open) {
      form.resetFields();
      mutation.reset();
    }
  }, [open, form]);

  return (
    <Modal
      open={open}
      title="修改管理员密码"
      width={440}
      centered
      destroyOnHidden
      onCancel={() => { if (!mutation.isPending) onClose(); }}
      footer={
        <Space>
          <Button disabled={mutation.isPending} onClick={onClose}>取消</Button>
          <Button
            type="primary"
            icon={<KeyRound size={15} aria-hidden="true" />}
            loading={mutation.isPending}
            onClick={() => form.submit()}
          >
            更新密码
          </Button>
        </Space>
      }
    >
      {mutation.error ? (
        <Alert className="config-form-error" type="error" showIcon title={getSafeErrorMessage(mutation.error)} />
      ) : null}
      <Form form={form} layout="vertical" requiredMark="optional" onFinish={(values) => mutation.mutate(values)}>
        <Form.Item name="current_password" label="当前密码" rules={[{ required: true, message: "请输入当前密码" }]}>
          <Input.Password autoComplete="current-password" />
        </Form.Item>
        <Form.Item
          name="new_password"
          label="新密码"
          rules={[{ required: true, message: "请输入新密码" }, { min: 12, message: "至少 12 个字符" }, { max: 1024 }]}
        >
          <Input.Password autoComplete="new-password" placeholder="至少 12 个字符" />
        </Form.Item>
        <Form.Item
          name="confirm_password"
          label="确认新密码"
          dependencies={["new_password"]}
          rules={[
            { required: true, message: "请再次输入新密码" },
            ({ getFieldValue }) => ({
              validator: async (_, value) => {
                if (!value || getFieldValue("new_password") === value) return;
                throw new Error("两次输入的密码不一致");
              },
            }),
          ]}
        >
          <Input.Password autoComplete="new-password" />
        </Form.Item>
      </Form>
    </Modal>
  );
}
