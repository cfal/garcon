---
title: "Bản đồ trò chuyện"
description: "Lần theo fork và bàn giao trong Bản đồ trò chuyện và tìm các cuộc trò chuyện con được ủy quyền bằng bộ lọc thanh bên."
---

Bản đồ trò chuyện cho thấy các cuộc trò chuyện liên hệ với nhau như thế nào. Nó trả lời câu hỏi “công việc này bắt nguồn từ đâu?” mà không bắt bạn dựng lại chuỗi tab hay mốc thời gian.

[![Xem lại bản phát hành với báo cáo tác nhân và Bản đồ trò chuyện cạnh các cuộc trò chuyện lồng nhau trong thanh bên](../../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## Mở và điều hướng {#open-and-navigate}

Mở **Bản đồ trò chuyện** từ menu thêm của một cửa sổ không gian làm việc. Tìm một cuộc trò chuyện, mở rộng các thế hệ con của nó và chọn một mục để mở cuộc trò chuyện. Dùng các nút mở rộng/thu gọn để tập trung vào một mạch công việc trong không gian làm việc lớn.

Mỗi kết nối đi theo một fork hoặc bàn giao ngược về cuộc trò chuyện nguồn đã ghi. Để chỉ tìm các fork và bàn giao trực tiếp từ một cuộc trò chuyện, hãy dùng `source:<chat-id>` trong [tìm kiếm thanh bên](/vi/search/).

## Tạo quan hệ nguồn gốc rõ nghĩa {#create-meaningful-lineage}

Fork một cuộc trò chuyện để thử phương án khác hoặc dùng bàn giao để tiếp tục với ngữ cảnh đã chuẩn bị. Mỗi thao tác trong hai thao tác này tạo một kết nối trên Bản đồ trò chuyện. Không thao tác nào mặc định gán cuộc trò chuyện mẹ cho quan hệ ủy quyền.

Đối với công việc được ủy quyền, hãy dùng tính năng lồng trong thanh bên hoặc bộ lọc `parent:<chat-id>`. Lần bắt đầu từ CLI với `--parent` hoặc lệnh `start_child_chat` mới từ đầu trong [Garcon Script](/vi/agent-commands/#delegated-work) sẽ gán cuộc trò chuyện mẹ mà không tạo kết nối trên bản đồ. Đổi cuộc trò chuyện mẹ bằng `set-parent` không làm thay đổi bản đồ.

Một lần khởi chạy từ script với `start_child_chat(..., copy_history=True)` ghi nhận cả hai quan hệ. Thanh bên hiện cuộc trò chuyện mẹ của quan hệ ủy quyền còn Bản đồ trò chuyện hiện một bản fork từ cuộc trò chuyện đã được sao chép lịch sử.

## Ngữ cảnh bị thiếu hoặc đã lưu trữ {#missing-or-archived-context}

Bản nháp bị loại khỏi bản đồ. Nếu nguồn đã ghi không khả dụng, bản đồ có thể hiện một nguồn bị thiếu ở vị trí đó. Hãy thử [tìm kiếm](/vi/search/) để định vị cuộc trò chuyện đã lưu trữ. Nguồn đã bị xóa thì không thể mở lại.

Dùng [Canvas](/vi/canvases/) để tự vẽ các kết nối của riêng bạn mà không làm thay đổi lịch sử fork hoặc bàn giao.
